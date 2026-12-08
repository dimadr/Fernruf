use std::{io::Read, path::Path};
#[cfg(not(windows))]
use std::io::Write;
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent};

use crate::local;

// Геометрия главного окна (Issue #3): пользовательский размер сохраняется между
// запусками и при старте ограничивается рабочей областью текущего монитора,
// чтобы окно всегда было видно целиком — на любом разрешении и масштабе.
const FILE: &str = "window.json";
const MAX_DIM: f64 = 20_000.0;
pub const MIN_WIDTH: f64 = 580.0;
pub const MIN_HEIGHT: f64 = 420.0;
// Стартовый размер рассчитан на четыре карточки серверов (2×2) в логических пикселях.
pub const DEFAULT_WIDTH: f64 = 960.0;
pub const DEFAULT_HEIGHT: f64 = 820.0;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Record {
    width: f64,
    height: f64,
}

/// Ограничивает логический размер минимумом и рабочей областью монитора.
/// `area` — (физическая ширина, физическая высота, масштаб); без монитора ограничение сверху нет.
pub fn fit(width: f64, height: f64, area: Option<(f64, f64, f64)>) -> (f64, f64) {
    let (max_w, max_h) = area
        .filter(|(w, h, s)| w.is_finite() && h.is_finite() && *s >= 1.0 && *w > 0.0 && *h > 0.0)
        .map(|(w, h, s)| (w / s - 20.0, h / s - 20.0))
        .unwrap_or((MAX_DIM, MAX_DIM));
    let clamp = |v: f64, min: f64, max: f64| {
        if !v.is_finite() {
            return min;
        }
        v.clamp(min, max.max(min)).round()
    };
    (clamp(width, MIN_WIDTH, max_w), clamp(height, MIN_HEIGHT, max_h))
}

/// Позиция по центру рабочей области монитора в логических пикселях.
pub fn center(width: f64, height: f64, area: Option<(f64, f64, f64)>) -> (f64, f64) {
    match area {
        Some((w, h, s)) if s >= 1.0 && w.is_finite() && h.is_finite() => {
            (((w / s - width) / 2.0).max(0.0), ((h / s - height) / 2.0).max(0.0))
        }
        _ => (0.0, 0.0),
    }
}

fn parse(raw: &str) -> Option<Record> {
    let record: Record = serde_json::from_str(raw).ok()?;
    let valid = |v: f64, min: f64| v.is_finite() && (min..=MAX_DIM).contains(&v);
    (valid(record.width, MIN_WIDTH) && valid(record.height, MIN_HEIGHT)).then_some(record)
}

/// Сохранённый размер или `None` (нет файла, повреждён, символическая ссылка) — тогда стартовый.
fn read(path: &Path) -> Option<Record> {
    let mut file = local::private_file(path, false).ok()?;
    let mut raw = String::new();
    file.read_to_string(&mut raw).ok()?;
    parse(&raw)
}

fn write(path: &Path, record: Record) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    #[cfg(windows)]
    {
        // A private temporary file plus an atomic replace: a crash or a
        // concurrent reader never sees a half-written geometry record.
        local::write_private_atomic(path, &bytes)
    }
    #[cfg(not(windows))]
    {
        let mut file = local::private_file(path, true)?;
        file.set_len(0)?;
        file.write_all(&bytes)
    }
}

fn area<R: tauri::Runtime>(window: &WebviewWindow<R>) -> Option<(f64, f64, f64)> {
    let monitor = window.current_monitor().ok()??;
    let size = monitor.size();
    let scale = monitor.scale_factor();
    Some((size.width as f64, size.height as f64, scale))
}

/// Применяет сохранённый (или стартовый) размер и центрирует окно на текущем мониторе.
pub fn restore<R: tauri::Runtime>(window: &WebviewWindow<R>, dir: &Path) {
    let saved = read(&dir.join(FILE));
    let (width, height) = fit(
        saved.map_or(DEFAULT_WIDTH, |r| r.width),
        saved.map_or(DEFAULT_HEIGHT, |r| r.height),
        area(window),
    );
    let scale = window.scale_factor().unwrap_or(1.0);
    let _ = window.set_size(PhysicalSize::new(width * scale, height * scale));
    let (x, y) = center(width, height, area(window));
    let _ = window.set_position(PhysicalPosition::new(x * scale, y * scale));
}

/// Вызывается из `on_window_event`: сохраняет логический размер после изменения окна.
pub fn remember<R: tauri::Runtime>(window: &tauri::Window<R>, event: &WindowEvent, dir: &Path) {
    let WindowEvent::Resized(size) = event else { return };
    let scale = window.scale_factor().unwrap_or(1.0);
    let record = Record { width: size.width as f64 / scale, height: size.height as f64 / scale };
    if record.width < MIN_WIDTH || record.height < MIN_HEIGHT || record.width > MAX_DIM || record.height > MAX_DIM {
        return;
    }
    let _ = write(&dir.join(FILE), record);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(width: f64, height: f64) -> Record {
        Record { width, height }
    }

    #[test]
    fn default_fits_four_cards() {
        let (w, h) = fit(DEFAULT_WIDTH, DEFAULT_HEIGHT, None);
        assert!(w >= 900.0 && h >= 780.0);
    }

    #[test]
    fn saved_size_is_kept_on_large_screen() {
        assert_eq!(fit(1200.0, 900.0, Some((2560.0, 1440.0, 1.0))), (1200.0, 900.0));
    }

    #[test]
    fn saved_size_is_capped_to_work_area_and_scale() {
        let (w, h) = fit(2000.0, 1500.0, Some((2560.0, 1440.0, 2.0)));
        assert_eq!((w, h), (1260.0, 700.0));
    }

    #[test]
    fn tiny_screen_keeps_minimum() {
        assert_eq!(fit(2000.0, 1500.0, Some((800.0, 500.0, 2.0))), (MIN_WIDTH, MIN_HEIGHT));
    }

    #[test]
    fn garbage_or_missing_record_falls_back() {
        assert!(parse("{}").is_none());
        assert!(parse("{\"width\":10,\"height\":20}").is_none());
        assert!(parse("not json").is_none());
        let kept = parse("{\"width\":1000.5,\"height\":700.4}").unwrap();
        assert_eq!((kept.width, kept.height), (1000.5, 700.4));
    }

    #[test]
    fn center_keeps_window_on_screen() {
        assert_eq!(center(960.0, 820.0, Some((2560.0, 1440.0, 2.0))), (160.0, 0.0));
        assert_eq!(center(960.0, 820.0, None), (0.0, 0.0));
    }

    #[test]
    fn persisted_record_round_trips_through_file() {
        let tmp = std::env::temp_dir().join(format!("fernruf-geometry-{}", std::process::id()));
        let dir = tmp.join("geometry");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read(&dir.join(FILE)).is_none());
        write(&dir.join(FILE), record(1234.0, 777.0)).unwrap();
        assert_eq!(read(&dir.join(FILE)), Some(record(1234.0, 777.0)));
        std::fs::write(dir.join(FILE), "{\"width\":1,\"height\":2}").unwrap();
        assert!(read(&dir.join(FILE)).is_none());
    }
}
