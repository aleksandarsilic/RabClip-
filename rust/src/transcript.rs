use std::fs;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;
use std::time::SystemTime;

use crate::cli::{Options, WhisperEngine};

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

pub fn parse_timestamp(value: &str) -> Result<f64, String> {
    let normalized = value.trim().replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    let seconds = match parts.len() {
        3 => {
            let hours: f64 = parse_part(parts[0], "hours")?;
            let minutes: f64 = parse_part(parts[1], "minutes")?;
            let seconds = parse_part(parts[2], "seconds")?;
            hours * 3600.0 + minutes * 60.0 + seconds
        }
        2 => parse_part(parts[0], "minutes")? * 60.0 + parse_part(parts[1], "seconds")?,
        1 => parse_part(parts[0], "seconds")?,
        _ => return Err(format!("invalid SRT timestamp '{value}'")),
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("invalid SRT timestamp '{value}'"));
    }
    Ok(seconds)
}

fn parse_part(value: &str, name: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .map_err(|_| format!("invalid SRT {name} in '{value}'"))
}

pub fn parse_srt(contents: &str) -> Result<Vec<Segment>, String> {
    let normalized = contents.replace("\r\n", "\n").replace('\r', "\n");
    let mut segments = Vec::new();
    let mut block: Vec<&str> = Vec::new();

    for line in normalized.lines() {
        if line.trim().is_empty() {
            parse_block(&block, &mut segments)?;
            block.clear();
        } else {
            block.push(line);
        }
    }
    parse_block(&block, &mut segments)?;

    segments.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(segments)
}

fn parse_block(block: &[&str], segments: &mut Vec<Segment>) -> Result<(), String> {
    if block.is_empty() {
        return Ok(());
    }
    let arrow_index = block
        .iter()
        .position(|line| line.contains("-->"))
        .ok_or_else(|| "SRT block is missing a '-->' timestamp separator".to_owned())?;
    let timestamps: Vec<&str> = block[arrow_index].split("-->").collect();
    if timestamps.len() != 2 {
        return Err("SRT timestamp line must contain exactly one '-->'".to_owned());
    }

    let start = parse_timestamp(timestamps[0])?;
    let end = parse_timestamp(timestamps[1])?;
    let text = block[arrow_index + 1..]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    if !text.is_empty() && end > start {
        segments.push(Segment { start, end, text });
    }
    Ok(())
}

pub fn slice_srt(segments: &[Segment], start: f64, end: f64) -> String {
    let mut output = String::new();
    let mut index = 1usize;

    for segment in segments {
        if segment.end <= start || segment.start >= end {
            continue;
        }
        let local_start = (segment.start.max(start) - start).max(0.0);
        let local_end = (segment.end.min(end) - start).max(local_start);
        output.push_str(&format!(
            "{index}\n{} --> {}\n{}\n\n",
            format_srt_timestamp(local_start),
            format_srt_timestamp(local_end),
            segment.text.trim()
        ));
        index += 1;
    }
    output
}

fn format_srt_timestamp(seconds: f64) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let hours = total_ms / 3_600_000;
    let minutes = (total_ms % 3_600_000) / 60_000;
    let secs = (total_ms % 60_000) / 1000;
    let millis = total_ms % 1000;
    format!("{hours:02}:{minutes:02}:{secs:02},{millis:03}")
}

pub fn ensure_transcript(
    options: &Options,
    work_dir: &Path,
) -> Result<Option<Vec<Segment>>, String> {
    if let Some(path) = &options.transcript {
        let contents = fs::read_to_string(path)
            .map_err(|error| format!("could not read transcript {}: {error}", path.display()))?;
        return Ok(Some(parse_srt(&contents)?));
    }

    let Some(model) = options.whisper_model.as_ref() else {
        return Ok(None);
    };

    let audio = work_dir.join("transcription.wav");
    extract_audio(&options.input, &audio)?;

    let (binary, engine) = find_whisper(options)?;
    let expected = match engine {
        WhisperEngine::Cpp => work_dir.join("transcript.srt"),
        WhisperEngine::Python | WhisperEngine::Auto => work_dir.join("transcription.srt"),
    };
    let _ = fs::remove_file(&expected);
    let started = SystemTime::now();
    let mut command = Command::new(&binary);

    match engine {
        WhisperEngine::Cpp => {
            let prefix = work_dir.join("transcript");
            command
                .arg("-m")
                .arg(model)
                .arg("-f")
                .arg(&audio)
                .arg("-osrt")
                .arg("-of")
                .arg(prefix);
        }
        WhisperEngine::Python | WhisperEngine::Auto => {
            command
                .arg(&audio)
                .arg("--model")
                .arg(model)
                .arg("--output_format")
                .arg("srt")
                .arg("--output_dir")
                .arg(work_dir)
                .arg("--fp16")
                .arg("False")
                .arg("--verbose")
                .arg("False");
        }
    }

    let output = command
        .stdout(Stdio::null())
        .output()
        .map_err(|error| format!("could not start Whisper {}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!(
            "local Whisper failed: {}",
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }

    let srt_path = if expected.exists() {
        expected
    } else {
        recent_srt(work_dir, started)?
            .ok_or_else(|| "local Whisper did not produce an SRT file".to_owned())?
    };
    let contents = fs::read_to_string(&srt_path)
        .map_err(|error| format!("could not read {}: {error}", srt_path.display()))?;
    Ok(Some(parse_srt(&contents)?))
}

fn extract_audio(input: &Path, audio: &Path) -> Result<(), String> {
    let output = Command::new("ffmpeg")
        .arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(input)
        .arg("-vn")
        .arg("-ac")
        .arg("1")
        .arg("-ar")
        .arg("16000")
        .arg("-c:a")
        .arg("pcm_s16le")
        .arg(audio)
        .output()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffmpeg could not extract audio for Whisper: {}",
            tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(())
}

fn find_whisper(options: &Options) -> Result<(std::path::PathBuf, WhisperEngine), String> {
    if let Some(binary) = &options.whisper_bin {
        let name = binary
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let engine = match options.whisper_engine {
            WhisperEngine::Auto => {
                if name.contains("cli") || name.contains("cpp") || name.contains("main") {
                    WhisperEngine::Cpp
                } else {
                    WhisperEngine::Python
                }
            }
            other => other,
        };
        let is_available = binary.exists()
            || Command::new(binary)
                .arg("--help")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok();
        if !is_available {
            return Err(format!(
                "Whisper executable does not exist or cannot be started: {}",
                binary.display()
            ));
        }
        return Ok((binary.clone(), engine));
    }

    let candidates = [
        ("whisper-cli", WhisperEngine::Cpp),
        ("whisper-cpp", WhisperEngine::Cpp),
        ("whisper", WhisperEngine::Python),
    ];
    for (name, default_engine) in candidates {
        if Command::new(name).arg("--help").output().is_ok() {
            let engine = match options.whisper_engine {
                WhisperEngine::Auto => default_engine,
                other => other,
            };
            return Ok((std::path::PathBuf::from(name), engine));
        }
    }

    Err("no local Whisper executable found; install whisper.cpp or openai-whisper, or pass --whisper-bin".to_owned())
}

fn recent_srt(work_dir: &Path, started: SystemTime) -> Result<Option<std::path::PathBuf>, String> {
    let entries = fs::read_dir(work_dir)
        .map_err(|error| format!("could not inspect {}: {error}", work_dir.display()))?;
    let mut newest: Option<(SystemTime, std::path::PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("srt") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(started);
        if modified < started {
            continue;
        }
        if newest
            .as_ref()
            .map(|(time, _)| modified > *time)
            .unwrap_or(true)
        {
            newest = Some((modified, path));
        }
    }
    Ok(newest.map(|(_, path)| path))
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
    fn parses_srt_timestamps() {
        assert_eq!(parse_timestamp("00:01:02,500").unwrap(), 62.5);
        assert_eq!(parse_timestamp("01:02.250").unwrap(), 62.25);
        assert!(parse_timestamp("not a time").is_err());
    }

    #[test]
    fn parses_segments() {
        let srt = "1\n00:00:01,000 --> 00:00:03,500\nHello there.\n\n\
                   2\n00:00:04,000 --> 00:00:06,000\nAnd welcome.\n";
        let segments = parse_srt(srt).unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].text, "Hello there.");
        assert_eq!(segments[1].start, 4.0);
    }

    #[test]
    fn slices_segments_with_local_timings() {
        let segments = vec![
            Segment {
                start: 10.0,
                end: 12.0,
                text: "First".to_owned(),
            },
            Segment {
                start: 13.0,
                end: 15.0,
                text: "Second".to_owned(),
            },
        ];
        let srt = slice_srt(&segments, 11.0, 14.0);
        assert!(srt.contains("00:00:00,000 --> 00:00:01,000"));
        assert!(srt.contains("First"));
        assert!(srt.contains("Second"));
        assert!(!srt.contains("Third"));
    }
}
