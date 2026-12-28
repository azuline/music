//! The templates module previews the configured path templates with sample data.

use music_core::config::{Config, VirtualViewEntity};
use music_core::templates::{PathTemplate, evaluate_release_template, evaluate_track_template, get_sample_music};

use crate::cli::CliError;
use crate::terminal::{Style, echo, echo_raw, style};

type Result<T> = std::result::Result<T, CliError>;

pub fn preview_path_templates(c: &Config) -> Result<()> {
    preview_release_template(c, "Source Directory - Release", &c.path_templates.source.release)?;
    preview_track_template(c, "Source Directory - Track", &c.path_templates.source.track)?;
    for view in &c.vfs.views {
        echo("");
        if !matches!(view.entity, VirtualViewEntity::Track | VirtualViewEntity::Playlist) {
            preview_release_template(c, &format!("{} - Release", view.name), &view.path_templates.release)?;
        }
        preview_track_template(c, &format!("{} - Track", view.name), &view.path_templates.track)?;
    }
    Ok(())
}

fn preview_release_template(c: &Config, label: &str, template: &PathTemplate) -> Result<()> {
    echo(&style(
        &format!("{label}:"),
        Style {
            underline: true,
            ..Style::DIM
        },
    ));
    for (i, (release, _)) in get_sample_music(&c.music_source_dir).iter().enumerate() {
        let position = (i + 1).to_string();
        echo_raw(&style(&format!("  Sample {position}: "), Style::DIM));
        echo(&evaluate_release_template(template, release, None, Some(&position))?);
    }
    Ok(())
}

fn preview_track_template(c: &Config, label: &str, template: &PathTemplate) -> Result<()> {
    echo(&style(
        &format!("{label}:"),
        Style {
            underline: true,
            ..Style::DIM
        },
    ));
    for (i, (_, track)) in get_sample_music(&c.music_source_dir).iter().enumerate() {
        let position = (i + 1).to_string();
        echo_raw(&style(&format!("  Sample {position}: "), Style::DIM));
        echo(&evaluate_track_template(template, track, None, Some(&position))?);
    }
    Ok(())
}
