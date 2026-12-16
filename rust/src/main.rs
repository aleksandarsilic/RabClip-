use std::process::ExitCode;

use rabclip_core::{cli, manifest, pipeline};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let Some(options) = cli::parse()? else {
        return Ok(());
    };

    eprintln!("Probing video...");
    eprintln!("Finding speech and pauses...");
    eprintln!("Loading transcript...");

    let generation = pipeline::generate(&options)?;
    eprintln!("Selected {} clip candidate(s).", generation.clips.len());

    let failures = generation
        .clips
        .iter()
        .filter(|clip| clip.error.is_some())
        .count();
    for (index, clip) in generation.clips.iter().enumerate() {
        if let Some(error) = &clip.error {
            eprintln!("clip {:02}: {error}", index + 1);
        }
    }

    let manifest_path = options.output.join("clips.json");
    manifest::write_manifest(
        &manifest_path,
        &options.input,
        generation.duration,
        &generation.clips,
    )?;

    println!("Manifest: {}", manifest_path.display());
    if options.dry_run {
        println!("Dry run: no video files were rendered.");
    } else {
        println!("Clips: {}", options.output.display());
    }

    if failures > 0 {
        return Err(format!("{failures} clip(s) failed to render"));
    }
    Ok(())
}
