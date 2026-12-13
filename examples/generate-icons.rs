use anyhow::{Context, Result};
use image::imageops::FilterType;
use std::{env, fs};

fn main() -> Result<()> {
    let root = env::current_dir().context("finding the project directory")?;
    let source = root.join("assets/RusmuX-Logo.png");
    let destination = root.join("assets/icons");
    fs::create_dir_all(&destination).context("creating icon output directory")?;
    let logo = image::open(&source).with_context(|| format!("opening {}", source.display()))?;

    for size in [16, 32, 64, 128, 256, 512, 1024] {
        let path = destination.join(format!("rusmux-{size}.png"));
        logo.resize_exact(size, size, FilterType::Lanczos3)
            .save(&path)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    println!("Generated Rusmux icons in {}", destination.display());
    Ok(())
}
