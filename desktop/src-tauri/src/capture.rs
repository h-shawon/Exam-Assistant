//! Screenshots of the screen, kept in memory.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::{ImageFormat, RgbaImage};

/// The first monitor as a PNG. Nothing is left on disk.
pub fn capture_primary() -> Result<Vec<u8>, String> {
    let monitors =
        xcap::Monitor::all().map_err(|e| format!("Can't list the screens: {e}"))?;
    let monitor = monitors
        .into_iter()
        .next()
        .ok_or("No screen was found.")?;
    let image = capture_monitor(&monitor).map_err(|e| format!("Can't capture the screen: {e}"))?;
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|e| format!("Can't prepare the picture: {e}"))?;
    Ok(png.into_inner())
}

/// xcap leaves a file behind on Wayland if something fails, so Wayland has its
/// own code here. Elsewhere xcap reads the screen into memory.
fn capture_monitor(monitor: &xcap::Monitor) -> Result<RgbaImage, String> {
    #[cfg(target_os = "linux")]
    if portal::is_wayland() {
        let fail = |e: xcap::XCapError| e.to_string();
        return portal::capture(portal::Area {
            x: monitor.x().map_err(fail)?,
            y: monitor.y().map_err(fail)?,
            width: monitor.width().map_err(fail)?,
            height: monitor.height().map_err(fail)?,
        });
    }
    monitor.capture_image().map_err(|e| e.to_string())
}

/// The screenshots that earlier versions saved in the data folder.
pub fn saved(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(data_dir.join("captures")) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            let name = path.file_name().and_then(|name| name.to_str());
            name.and_then(|name| name.strip_prefix("screen-")?.strip_suffix(".png"))
                .is_some_and(|time| !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect()
}

/// Deletes them, and the folder if nothing else is in it.
pub fn delete_saved(data_dir: &Path) -> Result<(), String> {
    for path in saved(data_dir) {
        fs::remove_file(&path).map_err(|e| format!("Can't delete {}: {e}", path.display()))?;
    }
    // Fails if the folder holds something else, which then stays.
    let _ = fs::remove_dir(data_dir.join("captures"));
    Ok(())
}

/// Screenshots through the desktop's portal, which hands over a file.
#[cfg(target_os = "linux")]
mod portal {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::message::MatchRule;
    use image::RgbaImage;
    use percent_encoding::percent_decode_str;

    const WAIT: Duration = Duration::from_secs(60);

    /// The monitor's place in the picture of the whole desktop.
    #[derive(Clone, Copy)]
    pub struct Area {
        pub x: i32,
        pub y: i32,
        pub width: u32,
        pub height: u32,
    }

    pub fn is_wayland() -> bool {
        let var = |name| std::env::var(name).unwrap_or_default();
        var("XDG_SESSION_TYPE") == "wayland"
            || var("WAYLAND_DISPLAY").to_lowercase().contains("wayland")
    }

    pub fn capture(area: Area) -> Result<RgbaImage, String> {
        let fail = |e: dbus::Error| format!("The desktop portal failed: {e}");
        let connection = Connection::new_session().map_err(fail)?;
        let (responses, response) = mpsc::channel();
        // Listen before asking, so that a quick answer is not missed.
        connection
            .add_match(
                MatchRule::new_signal("org.freedesktop.portal.Request", "Response"),
                move |(code, results): (u32, PropMap), _, message| {
                    let uri = results.get("uri").and_then(|uri| uri.as_str()).map(str::to_owned);
                    let request = message.path().map(|path| path.to_string());
                    let _ = responses.send((request, code, uri));
                    true
                },
            )
            .map_err(fail)?;

        let portal = connection.with_proxy(
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            Duration::from_secs(10),
        );
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut options = PropMap::new();
        options.insert(
            "handle_token".into(),
            Variant(Box::new(format!("examassistant{nanos}")) as Box<dyn RefArg>),
        );
        options.insert("interactive".into(), Variant(Box::new(false)));
        let (request,): (dbus::Path<'static>,) = portal
            .method_call(
                "org.freedesktop.portal.Screenshot",
                "Screenshot",
                ("", options),
            )
            .map_err(fail)?;

        let deadline = Instant::now() + WAIT;
        loop {
            connection.process(Duration::from_millis(200)).map_err(fail)?;
            while let Ok((path, code, uri)) = response.try_recv() {
                if path.as_deref() == Some(&*request) {
                    return take(code, uri.as_deref(), area);
                }
            }
            if Instant::now() > deadline {
                // So that no file appears after this has given up.
                let pending = connection.with_proxy(
                    "org.freedesktop.portal.Desktop",
                    request,
                    Duration::from_secs(2),
                );
                let _: Result<(), _> =
                    pending.method_call("org.freedesktop.portal.Request", "Close", ());
                return Err("The desktop portal did not answer.".into());
            }
        }
    }

    /// Removes the portal's file when dropped, however reading it went.
    struct Temporary(PathBuf);

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    /// Reads the monitor's part of the portal's picture and deletes the file.
    fn take(code: u32, uri: Option<&str>, area: Area) -> Result<RgbaImage, String> {
        let file = uri
            .and_then(|uri| uri.strip_prefix("file://"))
            .and_then(|path| percent_decode_str(path).decode_utf8().ok())
            .map(|path| Temporary(PathBuf::from(path.into_owned())));
        if code != 0 {
            return Err("The screenshot was refused or cancelled.".into());
        }
        let file = file.ok_or("The desktop portal gave no picture.")?;
        let picture = image::open(&file.0)
            .map_err(|e| format!("Can't read the portal's picture: {e}"))?
            .to_rgba8();
        let x = u32::try_from(area.x).unwrap_or(0);
        let y = u32::try_from(area.y).unwrap_or(0);
        if x >= picture.width() || y >= picture.height() {
            return Err("The screen is outside the portal's picture.".into());
        }
        let width = area.width.min(picture.width() - x);
        let height = area.height.min(picture.height() - y);
        Ok(image::imageops::crop_imm(&picture, x, y, width, height).to_image())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const AREA: Area = Area {
            x: 1,
            y: 0,
            width: 2,
            height: 2,
        };

        /// A file with a space in its name, as a portal would report it.
        fn file(name: &str, contents: &[u8]) -> (PathBuf, String) {
            let path = std::env::temp_dir()
                .join(format!("exam assistant {name} {}.png", std::process::id()));
            fs::write(&path, contents).unwrap();
            let uri = format!("file://{}", path.display().to_string().replace(' ', "%20"));
            (path, uri)
        }

        #[test]
        fn deletes_the_file_after_reading_it() {
            let (path, uri) = file("good", b"");
            RgbaImage::new(4, 2).save(&path).unwrap();
            let picture = take(0, Some(&uri), AREA).unwrap();
            assert_eq!((picture.width(), picture.height()), (2, 2));
            assert!(!path.exists());
        }

        #[test]
        fn deletes_the_file_after_an_error_too() {
            let (path, uri) = file("damaged", b"not a picture");
            assert!(take(0, Some(&uri), AREA).is_err());
            assert!(!path.exists());

            let (path, uri) = file("refused", b"x");
            assert!(take(1, Some(&uri), AREA).is_err());
            assert!(!path.exists());

            let (path, uri) = file("outside", b"");
            RgbaImage::new(1, 1).save(&path).unwrap();
            assert!(take(0, Some(&uri), AREA).is_err());
            assert!(!path.exists());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_the_screenshots_it_saved() {
        let data = std::env::temp_dir().join(format!("exam-assistant-captures-{}", std::process::id()));
        let dir = data.join("captures");
        fs::create_dir_all(&dir).unwrap();
        for name in ["screen-1.png", "screen-23.png", "screen-.png", "mine.png"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        assert_eq!(saved(&data).len(), 2);
        delete_saved(&data).unwrap();
        assert!(saved(&data).is_empty());
        assert!(dir.join("mine.png").exists() && dir.join("screen-.png").exists());
        fs::remove_dir_all(&data).unwrap();
    }
}
