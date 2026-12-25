use pulsemon_core::{MetricUnit, MetricValue};

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else if val >= 100.0 {
        format!("{:.1} {}", val, UNITS[unit])
    } else {
        format!("{:.2} {}", val, UNITS[unit])
    }
}

pub fn format_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

pub fn format_link_speed(bps: u64) -> String {
    if bps == 0 {
        return "-".to_string();
    }
    if bps >= 1_000_000_000 {
        format!("{:.1} Gbps", bps as f64 / 1e9)
    } else if bps >= 1_000_000 {
        format!("{:.0} Mbps", bps as f64 / 1e6)
    } else if bps >= 1_000 {
        format!("{:.0} Kbps", bps as f64 / 1e3)
    } else {
        format!("{} bps", bps)
    }
}

pub fn format_metric_value(value: &MetricValue, unit: &MetricUnit) -> String {
    let suffix = match unit {
        MetricUnit::Percent => "%",
        MetricUnit::Celsius => " C",
        MetricUnit::Rpm => " RPM",
        MetricUnit::Watts => " W",
        MetricUnit::Volts => " V",
        MetricUnit::MHz => " MHz",
        MetricUnit::Bytes => "",
        MetricUnit::BytesPerSec => "",
        MetricUnit::None => "",
        MetricUnit::Custom(s) => s.as_str(),
    };

    match value {
        MetricValue::Float(v) => match unit {
            MetricUnit::Bytes => format_bytes(*v as u64),
            MetricUnit::BytesPerSec => format_rate(*v as u64),
            _ => format!("{:.1}{}", v, suffix),
        },
        MetricValue::Int(v) => match unit {
            MetricUnit::Bytes => format_bytes((*v).max(0) as u64),
            MetricUnit::BytesPerSec => format_rate((*v).max(0) as u64),
            _ => format!("{}{}", v, suffix),
        },
        MetricValue::Bool(b) => {
            if *b {
                "Yes".to_string()
            } else {
                "No".to_string()
            }
        }
        MetricValue::Text(s) => s.clone(),
    }
}
