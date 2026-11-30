use crate::{
    host_error::{self, HostError},
    ssh_runner,
};

#[derive(serde::Serialize)]
pub struct Metrics {
    hostname: String,
    os: String,
    cpu: f64,
    ram: f64,
    disk: f64,
    uptime: u64,
    load: String,
}

const PROBE: &str = r#"
export LC_ALL=C
echo __METRICS_BEGIN__
printf 'hostname=%s\n' "$(hostname)"
awk -F= '$1=="PRETTY_NAME" {sub(/^"/,"",$2); sub(/"$/,"",$2); print "os=" $2}' /etc/os-release
{
    head -n 1 /proc/stat
    sleep 1
    head -n 1 /proc/stat
} | awk '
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

#[tauri::command]
pub async fn ssh_metrics(host: String) -> Result<Metrics, HostError> {
    let result = ssh_runner::run(&host, PROBE).await?;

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

    Ok(Metrics {
        hostname: value("hostname")?,
        os: value("os").unwrap_or_else(|_| "Linux".into()),
        cpu: number("cpu")?,
        ram: number("ram")?,
        disk: number("disk")?,
        uptime: value("uptime")?.parse::<u64>().map_err(|e| e.to_string())?,
        load: value("load")?,
    })
}
