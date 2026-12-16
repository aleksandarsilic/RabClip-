use std::env;
use std::path::PathBuf;

const HELP: &str = "\
rabclip-core — local, API-key-free clip engine

Usage:
  rabclip-core --input <video> [options]

Required:
  --input <path>            Local video file to clip

Options:
  --output <dir>            Output directory (default: rabclip-output)
  --clips <count>           Maximum number of clips to render (default: 5)
  --min-seconds <seconds>   Minimum clip length (default: 15)
  --max-seconds <seconds>   Maximum clip length (default: 60)
  --width <pixels>          Output width (default: 1080)
  --height <pixels>         Output height (default: 1920)
  --jobs <count>            Parallel ffmpeg renders (default: 4)
  --range-start <seconds>   Process from this second of the source (default: 0)
  --range-end <seconds>     Process up to this second of the source (default: end)
  --transcript <path>       Existing SRT captions to score and burn in
  --whisper-model <model>   Local Whisper model path/name; enables transcription
  --whisper-bin <path>      Explicit Whisper executable
  --whisper-engine <name>   auto, cpp, or python (default: auto)
  --no-captions             Do not burn captions even if a transcript exists
  --dry-run                 Select clips and write the manifest without rendering
  -h, --help                Show this help

No network services are contacted. ffmpeg and ffprobe must be installed.
Whisper is optional; without it, clip selection uses local audio and text rules.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhisperEngine {
    Auto,
    Cpp,
    Python,
}

impl WhisperEngine {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "cpp" | "whisper.cpp" => Ok(Self::Cpp),
            "python" | "openai-whisper" => Ok(Self::Python),
            other => Err(format!(
                "unknown --whisper-engine '{other}'; use auto, cpp, or python"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub input: PathBuf,
    pub output: PathBuf,
    pub clips: usize,
    pub min_seconds: f64,
    pub max_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub jobs: usize,
    pub transcript: Option<PathBuf>,
    pub whisper_model: Option<String>,
    pub whisper_bin: Option<PathBuf>,
    pub whisper_engine: WhisperEngine,
    pub no_captions: bool,
    pub dry_run: bool,
    /// First second of the source to process. `None` means the whole video.
    pub range_start: Option<f64>,
    /// Last second of the source to process. `None` means the video's end.
    pub range_end: Option<f64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output: PathBuf::from("rabclip-output"),
            clips: 5,
            min_seconds: 15.0,
            max_seconds: 60.0,
            width: 1080,
            height: 1920,
            jobs: 4,
            transcript: None,
            whisper_model: None,
            whisper_bin: None,
            whisper_engine: WhisperEngine::Auto,
            no_captions: false,
            dry_run: false,
            range_start: None,
            range_end: None,
        }
    }
}

pub fn parse() -> Result<Option<Options>, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    parse_from(&args)
}

fn parse_from(args: &[String]) -> Result<Option<Options>, String> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{HELP}");
        return Ok(None);
    }

    let mut options = Options::default();
    let mut index = 0usize;

    while index < args.len() {
        let argument = &args[index];
        match argument.as_str() {
            "--input" => options.input = PathBuf::from(take_value(args, &mut index, "--input")?),
            "--output" => options.output = PathBuf::from(take_value(args, &mut index, "--output")?),
            "--clips" => {
                let value = take_value(args, &mut index, "--clips")?;
                options.clips = parse_usize("--clips", &value)?;
            }
            "--min-seconds" => {
                let value = take_value(args, &mut index, "--min-seconds")?;
                options.min_seconds = parse_f64("--min-seconds", &value)?;
            }
            "--max-seconds" => {
                let value = take_value(args, &mut index, "--max-seconds")?;
                options.max_seconds = parse_f64("--max-seconds", &value)?;
            }
            "--width" => {
                let value = take_value(args, &mut index, "--width")?;
                options.width = parse_u32("--width", &value)?;
            }
            "--height" => {
                let value = take_value(args, &mut index, "--height")?;
                options.height = parse_u32("--height", &value)?;
            }
            "--jobs" => {
                let value = take_value(args, &mut index, "--jobs")?;
                options.jobs = parse_usize("--jobs", &value)?;
            }
            "--transcript" => {
                let value = take_value(args, &mut index, "--transcript")?;
                options.transcript = Some(PathBuf::from(value));
            }
            "--whisper-model" => {
                let value = take_value(args, &mut index, "--whisper-model")?;
                options.whisper_model = Some(value);
            }
            "--whisper-bin" => {
                let value = take_value(args, &mut index, "--whisper-bin")?;
                options.whisper_bin = Some(PathBuf::from(value));
            }
            "--whisper-engine" => {
                let value = take_value(args, &mut index, "--whisper-engine")?;
                options.whisper_engine = WhisperEngine::parse(&value)?;
            }
            "--no-captions" => options.no_captions = true,
            "--dry-run" => options.dry_run = true,
            "--range-start" => {
                let value = take_value(args, &mut index, "--range-start")?;
                options.range_start = Some(parse_non_negative_f64("--range-start", &value)?);
            }
            "--range-end" => {
                let value = take_value(args, &mut index, "--range-end")?;
                options.range_end = Some(parse_non_negative_f64("--range-end", &value)?);
            }
            other if other.starts_with("--") => return Err(format!("unknown option '{other}'")),
            other => {
                if options.input.as_os_str().is_empty() {
                    options.input = PathBuf::from(other);
                } else {
                    return Err(format!("unexpected argument '{other}'"));
                }
            }
        }
        index += 1;
    }

    validate(&options)?;
    Ok(Some(options))
}

fn take_value(args: &[String], index: &mut usize, option: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{option} needs a value"))
}

fn parse_f64(name: &str, value: &str) -> Result<f64, String> {
    let parsed: f64 = value
        .parse()
        .map_err(|_| format!("{name} must be a number, got '{value}'"))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(format!("{name} must be greater than zero"));
    }
    Ok(parsed)
}

fn parse_non_negative_f64(name: &str, value: &str) -> Result<f64, String> {
    let parsed: f64 = value
        .parse()
        .map_err(|_| format!("{name} must be a number, got '{value}'"))?;
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(format!("{name} must be zero or more seconds"));
    }
    Ok(parsed)
}

fn parse_usize(name: &str, value: &str) -> Result<usize, String> {
    let parsed: usize = value
        .parse()
        .map_err(|_| format!("{name} must be a whole number, got '{value}'"))?;
    if parsed == 0 {
        return Err(format!("{name} must be at least 1"));
    }
    Ok(parsed)
}

fn parse_u32(name: &str, value: &str) -> Result<u32, String> {
    let parsed: u32 = value
        .parse()
        .map_err(|_| format!("{name} must be a whole number, got '{value}'"))?;
    if parsed == 0 {
        return Err(format!("{name} must be at least 1"));
    }
    Ok(parsed)
}

fn validate(options: &Options) -> Result<(), String> {
    if options.input.as_os_str().is_empty() {
        return Err("missing --input <video>".to_owned());
    }
    if !options.input.exists() {
        return Err(format!(
            "input file does not exist: {}",
            options.input.display()
        ));
    }
    if options.min_seconds >= options.max_seconds {
        return Err("--min-seconds must be smaller than --max-seconds".to_owned());
    }
    if options.width & 1 == 1 || options.height & 1 == 1 {
        return Err("--width and --height must be even numbers".to_owned());
    }
    if let (Some(start), Some(end)) = (options.range_start, options.range_end) {
        if end <= start {
            return Err("--range-end must be greater than --range-start".to_owned());
        }
    }
    if options.range_end == Some(0.0) {
        return Err("--range-end must be greater than zero".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn test_input(name: &str) -> String {
        let path =
            std::env::temp_dir().join(format!("rabclip-cli-{name}-{}.mp4", std::process::id()));
        std::fs::write(&path, b"test").expect("fixture should be writable");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn help_does_not_require_an_input() {
        let result = parse_from(&args(&["--help"])).expect("help should parse");
        assert!(result.is_none());
    }

    #[test]
    fn parses_options() {
        let input = test_input("options");
        let arguments = args(&[
            "--input",
            &input,
            "--output",
            "clips",
            "--clips",
            "3",
            "--min-seconds",
            "10",
            "--max-seconds",
            "45",
            "--jobs",
            "2",
            "--dry-run",
        ]);
        let options = parse_from(&arguments)
            .expect("options should parse")
            .expect("help was not requested");
        assert_eq!(options.clips, 3);
        assert_eq!(options.min_seconds, 10.0);
        assert_eq!(options.max_seconds, 45.0);
        assert_eq!(options.jobs, 2);
        assert!(options.dry_run);
        let _ = std::fs::remove_file(input);
    }

    #[test]
    fn rejects_invalid_lengths() {
        let input = test_input("lengths");
        let arguments = args(&[
            "--input",
            &input,
            "--min-seconds",
            "60",
            "--max-seconds",
            "30",
        ]);
        assert!(parse_from(&arguments).is_err());
        let _ = std::fs::remove_file(input);
    }
}
