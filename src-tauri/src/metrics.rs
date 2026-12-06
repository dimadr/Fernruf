use crate::{
    history::{History, Reading},
    host_error::{self, HostError},
    ssh_runner,
};

#[derive(serde::Serialize)]
pub struct Metrics {
    hostname: String,
    os: String,
    #[serde(flatten)]
    reading: Reading,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_warning: Option<String>,
    uptime: u64,
    load: String,
}

const PROBE: &str = r#"
export LC_ALL=C
echo __METRICS_BEGIN__
printf 'hostname=%s\n' "$(hostname)"
awk -F= '$1=="PRETTY_NAME" {sub(/^"/,"",$2); sub(/"$/,"",$2); print "os=" $2}' /etc/os-release
network() {
    read -r clock _ < /proc/uptime || return
    read -r boot < /proc/sys/kernel/random/boot_id || return
    printf '%s_clock=%s\n%s_boot=%s\n' "$1" "$clock" "$1" "$boot"
    awk -v prefix="$1" 'index($0,":") {
        sub(/^[[:space:]]*/, ""); i=index($0,":"); dev=substr($0,1,i-1)
        if(dev=="lo") next
        $0=substr($0,i+1)
        if(++n>128 || NF!=16) { print prefix "_invalid=1"; exit }
        printf "%s_dev=%s %s %s\n",prefix,dev,$1,$9
    }' /proc/net/dev
}
network before
first_cpu=$(head -n 1 /proc/stat)
sleep 1
second_cpu=$(head -n 1 /proc/stat)
network after
printf '%s\n' "$first_cpu" "$second_cpu" | awk '
{
    total=0
    for(i=2;i<=9;i++) total+=$i
    idle=$5+$6
}
NR==1 {t=total; d=idle}
NR==2 && total>t {
    printf "cpu=%.1f\n",100*(1-(idle-d)/(total-t))
}'
awk '
/^MemTotal:/ {t=$2}
/^MemAvailable:/ {a=$2}
END {if(t>0) printf "ram=%.1f\n",100*(t-a)/t}
' /proc/meminfo
df -Pk / | awk 'NR==2 {gsub(/%/,"",$5); print "disk=" $5}'
awk '{printf "uptime=%.0f\n",$1}' /proc/uptime
awk '{print "load=" $1}' /proc/loadavg
echo __METRICS_END__
"#;

struct Counters<'a> {
    boot: &'a str,
    clock: f64,
    devices: std::collections::BTreeMap<&'a str, (u64, u64)>,
}

fn counters<'a>(text: &'a str, prefix: &str) -> Option<Counters<'a>> {
    let (mut boot, mut clock) = (None, None);
    let mut devices = std::collections::BTreeMap::new();
    for field in text.lines().filter_map(|line| line.strip_prefix(prefix)) {
        if let Some(id) = field.strip_prefix("_boot=") {
            boot = Some(id);
        } else if let Some(n) = field.strip_prefix("_clock=") {
            clock = n.parse::<f64>().ok();
        } else if field.starts_with("_invalid=") {
            return None;
        } else if let Some(line) = field.strip_prefix("_dev=") {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let counts = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
            if parts.next().is_some()
                || devices.len() >= 128
                || devices.insert(name, counts).is_some()
            {
                return None;
            }
        }
    }
    if devices.is_empty() {
        return None;
    }
    Some(Counters {
        boot: boot.filter(|s| !s.is_empty())?,
        clock: clock?,
        devices,
    })
}

fn rates(text: &str) -> Option<(Option<f64>, Option<f64>)> {
    let a = counters(text, "before")?;
    let b = counters(text, "after")?;
    let elapsed = b.clock - a.clock;
    if a.boot != b.boot
        || !elapsed.is_finite()
        || elapsed <= 0.
        || !a.devices.keys().eq(b.devices.keys())
    {
        return None;
    }
    let (mut rx, mut tx) = (Some(0u128), Some(0u128));
    for (name, (rx1, tx1)) in a.devices {
        let (rx2, tx2) = b.devices[name];
        rx = rx
            .zip(rx2.checked_sub(rx1))
            .map(|(sum, n)| sum + u128::from(n));
        tx = tx
            .zip(tx2.checked_sub(tx1))
            .map(|(sum, n)| sum + u128::from(n));
    }
    Some((
        rx.map(|v| v as f64 / elapsed).filter(|v| v.is_finite()),
        tx.map(|v| v as f64 / elapsed).filter(|v| v.is_finite()),
    ))
}

#[tauri::command]
pub async fn ssh_metrics(
    host: String,
    interval: Option<u32>,
    state: tauri::State<'_, History>,
    lock: tauri::State<'_, crate::applock::AppLock>,
) -> Result<Metrics, HostError> {
    lock.guard(std::time::Instant::now())?;
    let cadence = interval.unwrap_or(30);
    if !ssh_runner::valid_alias(&host) || !matches!(cadence, 15 | 30 | 60 | 120) {
        return Err("Invalid metrics request".into());
    }
    let document = ssh_runner::document()?;
    let mut result = collect(&document, &host).await;
    document.check()?;
    let written = state
        .save(host, cadence, result.as_ref().ok().map(|m| m.reading))
        .await;
    if let (Ok(metrics), Err(error)) = (&mut result, written) {
        metrics.history_warning = Some(error);
    }
    document.check()?;
    result
}

async fn collect(document: &ssh_runner::Document, host: &str) -> Result<Metrics, HostError> {
    let result = ssh_runner::run_in(document, host, PROBE).await?;
    host_error::check(&result)?;

    let text = String::from_utf8_lossy(&result.stdout);

    let (_, text) = text
        .split_once("__METRICS_BEGIN__")
        .ok_or("Missing metrics marker")?;

    let (text, _) = text
        .split_once("__METRICS_END__")
        .ok_or("Incomplete metrics")?;

    let value = |key: &str| -> Result<String, String> {
        text.lines()
            .filter_map(|line| line.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.trim().to_string())
            .ok_or_else(|| format!("Missing metric: {key}"))
    };

    let number = |key: &str| -> Result<f64, String> {
        let n = value(key)?.parse::<f64>().map_err(|e| e.to_string())?;
        if !n.is_finite() {
            return Err("Invalid metric".into());
        }
        Ok(n)
    };

    let (net_rx, net_tx) = rates(text).unwrap_or_default();
    Ok(Metrics {
        hostname: value("hostname")?,
        os: value("os").unwrap_or_else(|_| "Linux".into()),
        reading: Reading {
            cpu: number("cpu")?,
            ram: number("ram")?,
            disk: number("disk")?,
            net_rx,
            net_tx,
        },
        history_warning: None,
        uptime: value("uptime")?.parse::<u64>().map_err(|e| e.to_string())?,
        load: value("load")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAIR: &str = "before_clock=88.14\nbefore_boot=a\nbefore_dev=if0 18446744073709551000 200\nbefore_dev=if1 12 4\nafter_clock=89.14\nafter_boot=a\nafter_dev=if1 12 5\nafter_dev=if0 18446744073709551100 209";
    #[test]
    fn network_uses_exact_per_interface_deltas_and_remote_elapsed_time() {
        assert_eq!(rates(PAIR), Some((Some(100.), Some(10.))));
        assert_eq!(
            rates(&PAIR.replace("after_clock=89.14", "after_clock=90.14")),
            Some((Some(50.), Some(5.)))
        );
        assert_eq!(
            rates(&PAIR.replace("if1 12 5", "if1 0 5")),
            Some((None, Some(10.)))
        );
    }
    #[test]
    fn reboot_removed_interface_and_missing_data_yield_gaps() {
        for bad in [
            PAIR.replace("after_boot=a", "after_boot=b"),
            PAIR.replace("after_clock=89.14", "after_clock=1"),
            PAIR.replace("after_dev=if1", "after_dev=if2"),
            format!("{PAIR}\nafter_invalid=1"),
            String::new(),
        ] {
            assert!(rates(&bad).is_none());
        }
    }
}
