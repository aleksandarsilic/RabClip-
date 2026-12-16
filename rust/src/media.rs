use std::path::Path;
use std::process::Command;
use std::process::Stdio;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Silence {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub duration: f64,
    pub silences: Vec<Silence>,
}

pub fn ensure_tools() -> Result<(), String> {
    let ffmpeg = tool_available("ffmpeg");
    let ffprobe = tool_available("ffprobe");
    if ffmpeg && ffprobe {
        return Ok(());
    }

    let mut missing = Vec::new();
    if !ffmpeg {
        missing.push("ffmpeg");
    }
    if !ffprobe {
        missing.push("ffprobe");
    }
    Err(format!(
        "missing required tool(s): {}. Install ffmpeg and make sure both commands are on PATH",
        missing.join(", ")
    ))
}

fn tool_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub fn probe_duration(input: &Path) -> Result<f64, String> {
    let output = Command::new("ffprobe")
        .arg("-v")
        .arg("error")
        .arg("-show_entries")
        .arg("format=duration")
        .arg("-of")
        .arg("default=nw=1:nk=1")
        .arg(input)
        .output()
        .map_err(|error| format!("could not start ffprobe: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "ffprobe could not read the input video: {}",
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let duration = stdout
        .lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .find(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| "ffprobe did not report a usable video duration".to_owned())?;
    Ok(duration)
}

pub fn detect_silences(input: &Path, duration: f64) -> Result<Vec<Silence>, String> {
    let output = Command::new("ffmpeg")
        .arg("-hide_banner")
        .arg("-nostats")
        .arg("-i")
        .arg(input)
        .arg("-af")
        .arg("silencedetect=noise=-38dB:d=0.35")
        .arg("-f")
        .arg("null")
        .arg("-")
        .output()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;

    if !output.status.success() {
        return Err(format!(
            "ffmpeg could not analyse the input audio: {}",
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut silences = Vec::new();
    let mut pending_start: Option<f64> = None;

    for line in stderr.lines() {
        if let Some(start) = parse_number_after(line, "silence_start:") {
            pending_start = Some(start);
        }
        if let Some(end) = parse_number_after(line, "silence_end:") {
            if let Some(start) = pending_start.take() {
                push_silence(start, end, duration, &mut silences);
            }
        }
    }

    if let Some(start) = pending_start {
        push_silence(start, duration, duration, &mut silences);
    }

    silences.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    silences.dedup_by(|a, b| (a.start - b.start).abs() < 0.01 && (a.end - b.end).abs() < 0.01);
    Ok(silences)
}

pub fn speech_regions(duration: f64, silences: &[Silence], min_seconds: f64) -> Vec<Region> {
    let mut regions = Vec::new();
    let mut cursor = 0.0f64;

    for silence in silences {
        let start = silence.start.clamp(0.0, duration);
        let end = silence.end.clamp(start, duration);
        if start > cursor + min_seconds {
            regions.push(Region {
                start: cursor,
                end: start,
            });
        }
        cursor = cursor.max(end);
    }

    if duration > cursor + min_seconds {
        regions.push(Region {
            start: cursor,
            end: duration,
        });
    }
    regions
}

pub fn split_long_regions(regions: &[Region], min_seconds: f64, max_seconds: f64) -> Vec<Region> {
    let mut split = Vec::new();

    for region in regions {
        let mut start = region.start;
        while region.end - start > max_seconds {
            let remaining = region.end - (start + max_seconds);
            let end = if remaining > 0.0 && remaining < min_seconds {
                region.end - min_seconds
            } else {
                start + max_seconds
            };
            split.push(Region { start, end });
            start = end;
        }
        if region.end - start >= min_seconds {
            split.push(Region {
                start,
                end: region.end,
            });
        } else if let Some(last) = split.last_mut() {
            last.end = region.end;
        }
    }
    split
}

fn parse_number_after(line: &str, marker: &str) -> Option<f64> {
    let position = line.find(marker)?;
    let remainder = line[position + marker.len()..].trim_start();
    let token = remainder.split_whitespace().next()?;
    token.parse::<f64>().ok()
}

fn push_silence(start: f64, end: f64, duration: f64, silences: &mut Vec<Silence>) {
    let start = start.clamp(0.0, duration);
    let end = end.clamp(start, duration);
    if end - start >= 0.01 {
        silences.push(Silence { start, end });
    }
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(3);
    lines[start..].join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_silencedetect_lines() {
        assert_eq!(
            parse_number_after("[silencedetect] silence_start: 12.34", "silence_start:"),
            Some(12.34)
        );
        assert_eq!(
            parse_number_after(
                "[silencedetect] silence_end: 13.2 | silence_duration: 0.86",
                "silence_end:"
            ),
            Some(13.2)
        );
        assert_eq!(parse_number_after("nothing here", "silence_start:"), None);
    }

    #[test]
    fn builds_speech_regions_between_silences() {
        let silences = vec![
            Silence {
                start: 8.0,
                end: 9.0,
            },
            Silence {
                start: 30.0,
                end: 32.0,
            },
        ];
        let regions = speech_regions(40.0, &silences, 5.0);
        assert_eq!(
            regions,
            vec![
                Region {
                    start: 0.0,
                    end: 8.0
                },
                Region {
                    start: 9.0,
                    end: 30.0
                },
                Region {
                    start: 32.0,
                    end: 40.0
                },
            ]
        );
    }

    #[test]
    fn splits_long_speech_regions() {
        let regions = vec![Region {
            start: 0.0,
            end: 95.0,
        }];
        let split = split_long_regions(&regions, 15.0, 45.0);
        assert_eq!(
            split,
            vec![
                Region {
                    start: 0.0,
                    end: 45.0
                },
                Region {
                    start: 45.0,
                    end: 80.0
                },
                Region {
                    start: 80.0,
                    end: 95.0
                },
            ]
        );
    }
}
