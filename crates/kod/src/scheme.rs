//! Lets the system open kod for links such as `kod:https://kod.cafe/r/ROOM#KEY`, which the page of an
//! invitation has. kod asks before it goes into the room.

use std::env;
use std::path::Path;

const SCHEME: &str = "kod:";

/// The invitation in a link. Its parts are not checked here.
pub fn invitation(arg: &str) -> Option<String> {
    let (start, link) = arg.split_at_checked(SCHEME.len())?;
    start
        .eq_ignore_ascii_case(SCHEME)
        .then(|| link.trim_start_matches('/').to_owned())
}

/// Tells the system about it, for this user only.
pub fn register() -> Result<(), String> {
    let program = env::current_exe().map_err(|e| e.to_string())?;
    tell(&program)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn tell(program: &Path) -> Result<(), String> {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    const FILE: &str = "io.github.rakunlabs.kod.desktop";
    let home = env::var_os("HOME").map(PathBuf::from);
    let data = env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let data = data.filter(|dir| dir.is_absolute());
    let data = data.or_else(|| Some(home?.join(".local/share")));
    let data = data.ok_or("there is no home folder")?;
    let (apps, icons) = (data.join("applications"), data.join("icons"));
    let failed = |e: std::io::Error| format!("could not write into {}: {e}", data.display());
    fs::create_dir_all(&apps).map_err(failed)?;
    fs::create_dir_all(&icons).map_err(failed)?;
    let icon = icons.join("io.github.rakunlabs.kod.png");
    fs::write(&icon, include_bytes!("../../../assets/icon/kod.png")).map_err(failed)?;
    let entry = desktop_entry(program, &icon)?;
    fs::write(apps.join(FILE), entry).map_err(failed)?;
    // Without these programs, most systems find the file by themselves.
    Command::new("update-desktop-database")
        .arg(&apps)
        .output()
        .ok();
    let scheme = "x-scheme-handler/kod";
    let chosen = Command::new("xdg-mime")
        .args(["default", FILE, scheme])
        .output();
    chosen.ok();
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry(program: &Path, icon: &Path) -> Result<String, String> {
    let text = |path: &Path| {
        let text = path.to_str().filter(|text| !text.contains(['\n', '\r']));
        text.map(str::to_owned)
            .ok_or(format!("{} can't be in a desktop file", path.display()))
    };
    // Once for the quotes of the command, and once for the file.
    let mut command = String::new();
    for char in text(program)?.chars() {
        match char {
            '"' | '`' | '$' | '\\' => command.extend(['\\', '\\', char]),
            '%' => command.push_str("%%"),
            char => command.push(char),
        }
        if char == '\\' {
            command.push('\\');
        }
    }
    let icon = text(icon)?.replace('\\', "\\\\");
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=kod\nComment=A code editor\nExec=\"{command}\" %U\n\
         Icon={icon}\nTerminal=false\nCategories=Development;TextEditor;\n\
         MimeType=text/plain;inode/directory;x-scheme-handler/kod;\nStartupWMClass=io.github.rakunlabs.kod\n"
    ))
}

#[cfg(windows)]
fn tell(program: &Path) -> Result<(), String> {
    use std::process::Command;

    const KEY: &str = r"HKCU\Software\Classes\kod";
    let program = program.to_str().ok_or("the path of kod is not text")?;
    let open = format!(r"{KEY}\shell\open\command");
    let command = format!("\"{program}\" \"%1\"");
    for (key, name, value) in [
        (KEY, None, "URL:kod invitation"),
        (KEY, Some("URL Protocol"), ""),
        (&*open, None, &*command),
    ] {
        let mut reg = Command::new("reg");
        reg.args(["add", key, "/f", "/t", "REG_SZ", "/d", value]);
        match name {
            Some(name) => reg.args(["/v", name]),
            None => reg.arg("/ve"),
        };
        let done = reg.output().map_err(|e| e.to_string())?;
        if !done.status.success() {
            return Err("Windows did not take the change".into());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn tell(_: &Path) -> Result<(), String> {
    Err("macOS only opens links with an app, which kod is not yet. Copy the link and choose Join Room".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_have_an_invitation() {
        let link = "https://kod.cafe/r/room#key";
        for start in ["kod:", "KOD:", "kod://"] {
            assert_eq!(invitation(&format!("{start}{link}")).as_deref(), Some(link));
        }
        for other in ["", "kod", "ko", "kodu:x", "./kod:x", link, "ğüş"] {
            assert_eq!(invitation(other), None, "{other}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn the_desktop_file_has_the_program() {
        let entry = desktop_entry(Path::new("/home/a b/50%/kod"), Path::new("/i.png")).unwrap();
        assert!(
            entry.contains("\nExec=\"/home/a b/50%%/kod\" %U\n"),
            "{entry}"
        );
        assert!(desktop_entry(Path::new("/a\nExec=x"), Path::new("/i.png")).is_err());
    }
}
