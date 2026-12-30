//! The user defaults of the app.

use objc2_foundation::{NSString, NSUserDefaults};

/// Reads a text from the user defaults.
pub fn read_text(key: &str) -> Option<String> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(key))
        .map(|text| text.to_string())
}

/// Writes a text to the user defaults.
pub fn write_text(key: &str, text: &str) {
    let text = NSString::from_str(text);
    // SAFETY: The user defaults accept strings.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&text), &NSString::from_str(key));
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, thread, time::Duration};

    use super::*;

    /// macOS writes changed defaults to the disk after this time at the latest.
    const WRITE_DELAY: Duration = Duration::from_secs(1);

    #[test]
    fn reads_what_was_written() {
        // The tests have no bundle, so their file has the name of the program.
        const KEY: &str = "WheelhouseTest";
        write_text(KEY, "値 1");
        assert_eq!(read_text(KEY).as_deref(), Some("値 1"));
        NSUserDefaults::standardUserDefaults().removeObjectForKey(&NSString::from_str(KEY));
        assert_eq!(read_text(KEY), None);

        // macOS keeps an empty file.
        thread::sleep(WRITE_DELAY);
        let program = env::current_exe().unwrap();
        let name = program.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("wheelhouse_macos-"));
        let folder = env::home_dir().unwrap().join("Library/Preferences");
        fs::remove_file(folder.join(format!("{name}.plist"))).unwrap();
    }
}
