use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::cli::Options;
use crate::selection::Candidate;
use crate::transcript::slice_srt;

#[derive(Debug, Clone)]
pub struct RenderedClip {
    pub index: usize,
    pub file: Option<String>,
    pub start: f64,
    pub end: f64,
    pub score: f64,
    pub reason: String,
    pub error: Option<String>,
}

pub fn render_clips(options: &Options, candidates: &[Candidate]) -> Vec<RenderedClip> {
    if candidates.is_empty() {
        return Vec::new();
    }

    let (sender, receiver) = mpsc::channel::<(usize, Candidate)>();
    for (index, candidate) in candidates.iter().enumerate() {
        if sender.send((index, candidate.clone())).is_err() {
            break;
        }
    }
    drop(sender);

    let receiver = Arc::new(Mutex::new(receiver));
    let results = Arc::new(Mutex::new(Vec::new()));
    let options = Arc::new(options.clone());
    let input = Arc::new(absolute_input(&options.input));
    let workers = options.jobs.min(candidates.len()).max(1);

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let receiver = Arc::clone(&receiver);
            let results = Arc::clone(&results);
            let options = Arc::clone(&options);
            let input = Arc::clone(&input);

            scope.spawn(move || loop {
                let job = {
                    let guard = receiver.lock().expect("job receiver lock");
                    guard.recv()
                };
                let Ok((index, candidate)) = job else {
                    break;
                };
                let rendered = render_one(&options, &input, index, &candidate);
                results.lock().expect("result lock").push(rendered);
            });
        }
    });

    let mut rendered = Arc::try_unwrap(results)
        .expect("render threads finished")
        .into_inner()
        .expect("result lock");
    rendered.sort_by_key(|clip| clip.index);
    rendered
}

fn render_one(
    options: &Options,
    input: &Path,
    index: usize,
    candidate: &Candidate,
) -> RenderedClip {
    let file_name = format!("clip-{:02}.mp4", index + 1);
    let mut rendered = RenderedClip {
        index,
        file: Some(file_name.clone()),
        start: candidate.start,
        end: candidate.end,
        score: candidate.score,
        reason: candidate.reason.clone(),
        error: None,
    };

    if options.dry_run {
        return rendered;
    }

    let caption_name = if options.no_captions || candidate.segments.is_empty() {
        None
    } else {
        let name = format!("clip-{:02}.srt", index + 1);
        let output = options.output.join(&name);
        let srt = slice_srt(&candidate.segments, candidate.start, candidate.end);
        if let Err(error) = fs::write(&output, srt) {
            rendered.error = Some(format!("could not write {}: {error}", output.display()));
            return rendered;
        }
        Some(name)
    };

    let arguments = ffmpeg_args(
        options,
        input,
        candidate,
        &file_name,
        caption_name.as_deref(),
    );
    let output = Command::new("ffmpeg")
        .args(&arguments)
        .current_dir(&options.output)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();

    match output {
        Ok(output) if output.status.success() => rendered,
        Ok(output) => {
            rendered.error = Some(format!(
                "ffmpeg failed for {}: {}",
                file_name,
                tail(&String::from_utf8_lossy(&output.stderr))
            ));
            rendered
        }
        Err(error) => {
            rendered.error = Some(format!("could not start ffmpeg: {error}"));
            rendered
        }
    }
}

fn ffmpeg_args(
    options: &Options,
    input: &Path,
    candidate: &Candidate,
    file_name: &str,
    caption_name: Option<&str>,
) -> Vec<String> {
    let mut arguments = vec![
        "-y".to_owned(),
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-ss".to_owned(),
        format!("{:.3}", candidate.start),
        "-i".to_owned(),
        input.to_string_lossy().into_owned(),
        "-t".to_owned(),
        format!("{:.3}", candidate.duration()),
    ];

    let mut video_filter = format!(
        "scale={}:{}:force_original_aspect_ratio=increase,crop={}:{}",
        options.width, options.height, options.width, options.height
    );
    if let Some(caption_name) = caption_name {
        video_filter.push_str(&format!(",subtitles={caption_name}"));
    }

    arguments.extend([
        "-vf".to_owned(),
        video_filter,
        "-c:v".to_owned(),
        "libx264".to_owned(),
        "-preset".to_owned(),
        "veryfast".to_owned(),
        "-crf".to_owned(),
        "22".to_owned(),
        "-pix_fmt".to_owned(),
        "yuv420p".to_owned(),
        "-c:a".to_owned(),
        "aac".to_owned(),
        "-b:a".to_owned(),
        "160k".to_owned(),
        "-movflags".to_owned(),
        "+faststart".to_owned(),
        file_name.to_owned(),
    ]);
    arguments
}

fn absolute_input(input: &Path) -> PathBuf {
    if input.is_absolute() {
        return input.to_path_buf();
    }
    std::env::current_dir()
        .map(|directory| directory.join(input))
        .unwrap_or_else(|_| input.to_path_buf())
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

    fn options() -> Options {
        Options {
            output: PathBuf::from("out"),
            width: 1080,
            height: 1920,
            ..Options::default()
        }
    }

    fn candidate() -> Candidate {
        Candidate {
            start: 4.0,
            end: 20.0,
            score: 8.0,
            reason: String::new(),
            segments: Vec::new(),
        }
    }

    #[test]
    fn builds_vertical_ffmpeg_arguments() {
        let arguments = ffmpeg_args(
            &options(),
            Path::new("input.mp4"),
            &candidate(),
            "clip-01.mp4",
            Some("clip-01.srt"),
        );
        assert!(arguments.contains(&"-ss".to_owned()));
        assert!(arguments.contains(&"16.000".to_owned()));
        assert!(arguments
            .iter()
            .any(|argument| argument.contains("scale=1080:1920")));
        assert!(arguments
            .iter()
            .any(|argument| argument.contains("subtitles=clip-01.srt")));
        assert_eq!(arguments.last(), Some(&"clip-01.mp4".to_owned()));
    }

    #[test]
    fn dry_run_returns_a_plan_without_touching_ffmpeg() {
        let mut options = options();
        options.dry_run = true;
        let rendered = render_one(&options, Path::new("input.mp4"), 0, &candidate());
        assert_eq!(rendered.file.as_deref(), Some("clip-01.mp4"));
        assert!(rendered.error.is_none());
    }
}
