use std::fs;
use std::path::Path;

use crate::pipeline::GeneratedClip;

pub fn write_manifest(
    path: &Path,
    input: &Path,
    duration: f64,
    clips: &[GeneratedClip],
) -> Result<(), String> {
    let mut output = String::new();
    output.push_str("{\n");
    output.push_str("  \"engine\": \"rust-local-v1\",\n");
    output.push_str("  \"api_keys_required\": false,\n");
    output.push_str(&format!(
        "  \"input\": {},\n",
        json_string(&input.to_string_lossy())
    ));
    output.push_str(&format!("  \"duration_seconds\": {duration:.3},\n"));
    output.push_str("  \"clips\": [\n");

    for (index, clip) in clips.iter().enumerate() {
        output.push_str("    {\n");
        output.push_str(&format!("      \"index\": {},\n", index + 1));
        match &clip.file {
            Some(file) => output.push_str(&format!("      \"file\": {},\n", json_string(file))),
            None => output.push_str("      \"file\": null,\n"),
        }
        output.push_str(&format!("      \"start\": {:.3},\n", clip.start));
        output.push_str(&format!("      \"end\": {:.3},\n", clip.end));
        output.push_str(&format!("      \"score\": {:.2},\n", clip.score));
        output.push_str(&format!(
            "      \"reason\": {},\n",
            json_string(&clip.reason)
        ));
        match &clip.error {
            Some(error) => output.push_str(&format!("      \"error\": {}\n", json_string(error))),
            None => output.push_str("      \"error\": null\n"),
        }
        output.push_str("    }");
        if index + 1 < clips.len() {
            output.push(',');
        }
        output.push('\n');
    }

    output.push_str("  ]\n}\n");
    fs::write(path, output)
        .map_err(|error| format!("could not write manifest {}: {error}", path.display()))
}

fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_json_strings() {
        assert_eq!(
            json_string("a \"quote\"\nnext"),
            "\"a \\\"quote\\\"\\nnext\""
        );
    }

    #[test]
    fn writes_a_manifest() {
        let directory =
            std::env::temp_dir().join(format!("rabclip-manifest-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("clips.json");
        let clips = vec![GeneratedClip {
            file: Some("clip-01.mp4".to_owned()),
            start: 1.0,
            end: 16.0,
            score: 8.5,
            reason: "local rules".to_owned(),
            text: None,
            error: None,
        }];

        write_manifest(&path, Path::new("input.mp4"), 30.0, &clips).unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("\"api_keys_required\": false"));
        assert!(contents.contains("\"clip-01.mp4\""));
        assert!(contents.contains("\"score\": 8.50"));
        let _ = fs::remove_dir_all(directory);
    }
}
