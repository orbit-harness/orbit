//! `orbit config` subcommands (`template`).

use orbit_core::OrbitError;
use orbit_core::settings::{
    GLOBAL_SETTINGS_EXAMPLE_FILENAME, OrbitGlobalPaths, render_global_settings_template,
    write_atomic_str,
};
use serde_json::json;

use crate::cli::{Cli, ConfigCommands, OutputFormat};
use crate::output::{print_json, resolve_output_format};

pub(crate) fn dispatch(_cli: &Cli, action: ConfigCommands) -> Result<i32, OrbitError> {
    match action {
        ConfigCommands::Template {
            write,
            path,
            force,
            format,
        } => {
            let paths = OrbitGlobalPaths::resolve(None);
            let default_dest = paths.share_dir.join(GLOBAL_SETTINGS_EXAMPLE_FILENAME);
            let dest = path.unwrap_or(default_dest);
            let template = render_global_settings_template();
            let fmt = resolve_output_format(format);

            if write {
                let is_live_settings = dest == paths.settings_file
                    || dest.file_name().and_then(|n| n.to_str()) == Some("settings.json");
                if is_live_settings && dest.exists() && !force {
                    return Err(OrbitError::invalid(format!(
                        "refusing to overwrite existing {} without --force (write to {} instead or pass --force)",
                        dest.display(),
                        paths
                            .share_dir
                            .join(GLOBAL_SETTINGS_EXAMPLE_FILENAME)
                            .display()
                    )));
                }
                write_atomic_str(&dest, template)?;
                if fmt == OutputFormat::Json {
                    print_json(&json!({
                        "ok": true,
                        "written": true,
                        "path": dest.display().to_string(),
                        "settings_file": paths.settings_file.display().to_string(),
                    }))?;
                } else {
                    println!(
                        "Wrote commented global config template to {}",
                        dest.display()
                    );
                    println!(
                        "Copy or adapt sections into {} (JSONC comments & trailing commas supported).",
                        paths.settings_file.display()
                    );
                }
            } else if fmt == OutputFormat::Json {
                print_json(&json!({
                    "ok": true,
                    "written": false,
                    "default_path": dest.display().to_string(),
                    "settings_file": paths.settings_file.display().to_string(),
                    "template": template,
                }))?;
            } else {
                print!("{template}");
            }
            Ok(0)
        }
    }
}
