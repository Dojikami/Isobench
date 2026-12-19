//! A hardware window is a sampled, shared resource time series. Bracketing
//! does not interpolate peaks or grant a request ownership of a sample.
use super::*;

pub(super) struct Meter {
    pub summary: Value,
    pub expires: i64,
    accuracy: i64,
    samples: Vec<(i64, i64)>,
}
impl Meter {
    pub fn peak(&self, start: i64, end: i64, error: i64) -> Option<i64> {
        if self.summary["status"] != "measured" {
            return None;
        }
        let margin = error.checked_add(self.accuracy)?;
        if self.samples.first()?.0 > start.checked_sub(margin)?
            || self.samples.last()?.0 < end.checked_add(margin)?
        {
            return None;
        }
        let left = start.checked_add(margin)?;
        let right = end.checked_sub(margin)?;
        self.samples
            .iter()
            .filter(|(t, _)| *t >= left && *t <= right)
            .map(|(_, v)| *v)
            .max()
    }
}
pub(super) fn read(
    s: &Store,
    e: &ExperimentId,
    input: &Value,
    rule: &Rule,
    mut expires: i64,
) -> Result<Meter> {
    let data = &input["data"];
    let mut samples = vec![];
    let mut gaps = BTreeSet::new();
    let mut windows = vec![];
    let mut last = None;
    let mut gap = 0;
    let mut accuracy = 0;
    let mut peak_key = Value::Null;
    let mut peak = -1;
    for window in array(&data["sources"])? {
        let (src, events) = records(s, e.as_str(), window)?;
        let coverage = &window["coverage"];
        let prior = last.replace(text(&window["registration"]["id"])?);
        if src.continues.as_deref() != prior || window["registration"]["previous"].is_string() {
            gaps.insert("window_break");
        }
        if coverage["complete"] != true || events.is_empty() {
            gaps.insert("incomplete_window");
        }
        if coverage["conflicts"] != 0 || coverage["broken"] == true {
            gaps.insert("contradictory_source");
        }
        let error = integer(&src.accuracy_ns)?;
        accuracy = accuracy.max(error);
        if src.clock != rule.clock
            || error.saturating_add(integer(&rule.adapter_accuracy_ns)?)
                > integer(&rule.max_error_ns)?
        {
            gaps.insert("unqualified_meter_clock");
            continue;
        }
        if let Some(q) = &src.qualification {
            expires = expires.min(q.expires);
            if input["computed_at"].as_i64().context("missing cutoff")? >= q.expires
                || array(&window["records"])?
                    .iter()
                    .any(|r| r["received"].as_i64().is_none_or(|t| t >= q.expires))
            {
                gaps.insert("expired_meter");
            }
        } else {
            gaps.insert("unqualified_meter");
        }
        let first = samples.len();
        for ev in events {
            if ev["event"] != "occupied_bytes" {
                continue;
            }
            let t = integer(text(&ev["t_ns"])?)?;
            let n = text(&ev["value"])?.parse::<i64>()?;
            if n < 0 {
                gaps.insert("negative_occupancy");
            }
            if let Some(&(previous, _)) = samples.last() {
                if t <= previous {
                    gaps.insert("meter_clock_regressed");
                }
                gap = gap.max(t - previous);
            }
            if n > peak {
                peak = n;
                peak_key = json!([src.id, ev["seq"]]);
            }
            samples.push((t, n));
        }
        if samples.len() == first {
            gaps.insert("empty_window");
        }
        let mut window = json!({"source":src.id,"samples":samples.len()-first});
        if data["operating_rule"] == CURRENT {
            window["priority"] = json!(src.priority);
            // Old registrations can still be selected by a new computation.
            if src.priority != "essential" {
                gaps.insert("optional_hardware");
            }
        }
        windows.push(window);
    }
    if samples.is_empty() {
        gaps.insert("missing_meter");
    }
    if gap.saturating_add(accuracy.saturating_mul(2)) > integer(&rule.max_sample_gap_ns)? {
        gaps.insert("sampling_gap");
    }
    let status = if gaps.is_empty() {
        "measured"
    } else {
        "unsupported"
    };
    let summary = json!({"status":status,"gaps":gaps,"windows":windows,"clock":rule.clock,"attribution":"shared",
        "resource":data["points"][0]["load"]["resource"],"unit":"bytes",
        "max_spacing_ns":(samples.len()>1).then(||gap.to_string()),
        "observed_peak_bytes":(status=="measured").then(||peak.to_string()),"peak_key":peak_key});
    Ok(Meter {
        summary,
        expires,
        accuracy,
        samples,
    })
}
