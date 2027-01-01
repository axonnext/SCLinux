//! Files with a title in brackets, and lines with a name and a value below
//! it. The desktop and its programs have many of them, such as `x.desktop`.
//! Everything that isn't asked for stays as it was.
use crate::Core::platform;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// No file of this kind is longer than this.
const LONGEST: u64 = 4 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeyFile {
    lines: Vec<String>,
}

impl KeyFile {
    pub(crate) fn parse(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
        }
    }

    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        if !meta.is_file() || meta.len() > LONGEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self::parse(&String::from_utf8_lossy(&fs::read(path)?)))
    }

    pub(crate) fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        text
    }

    /// The place of the lines below a title.
    fn group(&self, name: &str) -> Option<(usize, usize)> {
        let start = self
            .lines
            .iter()
            .position(|line| title(line) == Some(name))?
            + 1;
        let below = self.lines[start..].iter();
        let length = below.take_while(|line| title(line).is_none()).count();
        Some((start, start + length))
    }

    fn line(&self, group: &str, key: &str) -> Option<usize> {
        let (start, end) = self.group(group)?;
        (start..end).find(|&line| pair(&self.lines[line]).is_some_and(|(name, _)| name == key))
    }

    pub(crate) fn get(&self, group: &str, key: &str) -> Option<&str> {
        let line = self.line(group, key)?;
        pair(&self.lines[line]).map(|(_, value)| value)
    }

    pub(crate) fn is(&self, group: &str, key: &str, value: bool) -> bool {
        let value = if value { "true" } else { "false" };
        self.get(group, key)
            .is_some_and(|own| own.eq_ignore_ascii_case(value))
    }

    /// A text that can be there in several languages, the best one first.
    pub(crate) fn local(&self, group: &str, key: &str, languages: &[String]) -> Option<&str> {
        languages
            .iter()
            .find_map(|language| self.get(group, &format!("{key}[{language}]")))
            .or_else(|| self.get(group, key))
    }

    /// Change a value. `None` takes the line away.
    pub(crate) fn set(&mut self, group: &str, key: &str, value: Option<&str>) {
        let line = self.line(group, key);
        match (line, value) {
            (Some(line), Some(value)) => self.lines[line] = format!("{key}={value}"),
            (Some(line), None) => {
                self.lines.remove(line);
            }
            (None, None) => (),
            (None, Some(value)) => {
                let end = self.group(group).map(|(start, end)| {
                    // Before the empty lines in front of the next title.
                    let empty = self.lines[start..end].iter().rev();
                    end - empty.take_while(|line| line.trim().is_empty()).count()
                });
                let end = end.unwrap_or_else(|| {
                    if self.lines.last().is_some_and(|line| !line.is_empty()) {
                        self.lines.push(String::new());
                    }
                    self.lines.push(format!("[{group}]"));
                    self.lines.len()
                });
                self.lines.insert(end, format!("{key}={value}"));
            }
        }
    }

    pub(crate) fn write(&self, path: &Path) -> io::Result<()> {
        write(path, self.text().as_bytes())
    }
}

fn title(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim_end(), value.trim_start()))
}

/// Put a file in the place of another one at once, so that no program ever
/// sees a part of it. A link keeps leading to it.
pub(super) fn write(path: &Path, text: &[u8]) -> io::Result<()> {
    let path = platform::real_path(path);
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mode = fs::metadata(&path).map_or(0o644, |meta| meta.permissions().mode() & 0o777);
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let new = folder.join(format!(
        ".{}.{}.new",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut options = fs::OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(mode).open(&new)?;
    let written = file
        .write_all(text)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&new, &path));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "# A comment=1\n[Desktop Entry]\nName=Editor\nName[de]=Schreiber\n\
        Hidden = true\n\n[Desktop Action new]\nName=New\n";

    #[test]
    fn values_belong_to_their_title() {
        let file = KeyFile::parse(FILE);
        assert_eq!(file.text(), FILE);
        assert_eq!(file.get("Desktop Entry", "Name"), Some("Editor"));
        assert_eq!(file.get("Desktop Action new", "Name"), Some("New"));
        assert!(file.get("Other", "Name").is_none());
        assert!(file.get("Desktop Action new", "Hidden").is_none());
        assert!(file.is("Desktop Entry", "Hidden", true));
        assert!(!file.is("Desktop Entry", "NoDisplay", false));
        let languages =
            |list: &[&str]| -> Vec<String> { list.iter().map(|name| (*name).to_owned()).collect() };
        let name = |list| file.local("Desktop Entry", "Name", &languages(list));
        assert_eq!(name(&["de_CH", "de"]), Some("Schreiber"));
        assert_eq!(name(&["fr"]), Some("Editor"));
    }

    #[test]
    fn only_the_line_that_is_changed_is_another_one() {
        let mut file = KeyFile::parse(FILE);
        file.set("Desktop Entry", "Hidden", None);
        file.set("Desktop Entry", "Icon", Some("edit"));
        file.set("Desktop Action new", "Name", Some("Neu"));
        file.set("Show", "one", Some("false"));
        assert_eq!(
            file.text(),
            "# A comment=1\n[Desktop Entry]\nName=Editor\nName[de]=Schreiber\nIcon=edit\n\n\
             [Desktop Action new]\nName=Neu\n\n[Show]\none=false\n"
        );
        file.set("Nothing", "x", None);
        file.set("Show", "one", None);
        assert!(file.get("Show", "one").is_none());
        let mut empty = KeyFile::default();
        empty.set("Show", "a", Some("b"));
        assert_eq!(empty.text(), "[Show]\na=b\n");
    }

    #[test]
    fn a_file_is_replaced_as_a_whole_and_links_stay() {
        let folder = crate::Core::tests_folder().join(format!("sc-keyfile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let real = folder.join("real/x.desktop");
        write(&real, b"[A]\nb=c\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = folder.join("link.desktop");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut file = KeyFile::read(&link).unwrap();
        file.set("A", "b", Some("d"));
        file.write(&link).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "[A]\nb=d\n");
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_dir(folder.join("real")).unwrap().count(), 1);
        fs::remove_dir_all(folder).unwrap();
    }
}
