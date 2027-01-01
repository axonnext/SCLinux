// SPDX-License-Identifier: GPL-3.0-only
//! The files that go into the packages agree with the programs: the same names,
//! places, languages and version.
use std::fs;

const APP: &str = "io.github.axonnext.SpaceClarity";
const LIBEXEC: &str = "/usr/libexec/spaceclarity";

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The value of `key` in a menu entry.
fn entry(name: &str, key: &str) -> Option<String> {
    let text = read(&format!("packaging/{name}.desktop"));
    assert!(text.starts_with("[Desktop Entry]\n"), "{name}");
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))
        .map(str::to_owned)
}

/// The code and the texts of every language but English.
fn languages() -> Vec<(String, String)> {
    let mut all = Vec::new();
    for file in fs::read_dir("Languages").unwrap() {
        let path = file.unwrap().path();
        let code = path.file_stem().unwrap().to_str().unwrap().to_owned();
        if path.extension().is_some_and(|end| end == "axn2") && code != "en" {
            all.push((code, fs::read_to_string(path).unwrap()));
        }
    }
    assert!(all.len() >= 10);
    all
}

/// What desktops call a language. The only French is for everybody who speaks it.
fn desktop_code(code: &str) -> String {
    match code {
        "fr-CA" => "fr".into(),
        _ => code.replace('-', "_"),
    }
}

/// A text of a language file.
fn text(language: &str, section: &str, name: &str) -> String {
    let start = language.find(&format!("\n  {section}: {{\n")).unwrap();
    let line = language[start..]
        .lines()
        .find_map(|line| line.strip_prefix(&format!("    {name}: \"")))
        .unwrap();
    line.strip_suffix('"').unwrap().to_owned()
}

#[test]
fn the_desktop_knows_both_windows_by_their_menu_entries() {
    for (name, source) in [
        (APP.to_owned(), "src/SpaceClarity/Core/mod.rs"),
        (format!("{APP}.Uninstall"), "uninstaller/main.rs"),
    ] {
        assert_eq!(entry(&name, "StartupWMClass").as_deref(), Some(&*name));
        let id = format!("const APP_ID: &str = \"{name}\";");
        assert!(read(source).contains(&id), "{source}");
    }
}

#[test]
fn the_menu_has_spaceclarity_its_help_and_its_uninstaller() {
    let build = read("packaging/build.sh");
    let uninstall = format!("{LIBEXEC}/uninstall");
    let help = "/usr/share/doc/spaceclarity/SpaceClarity-Help.html";
    let help = format!("xdg-open {help}");
    for (name, title, program) in [
        (APP.to_owned(), "SpaceClarity", "spaceclarity"),
        (format!("{APP}.Help"), "SpaceClarity Help", help.as_str()),
        (
            format!("{APP}.Uninstall"),
            "Uninstall SpaceClarity",
            uninstall.as_str(),
        ),
    ] {
        assert_eq!(entry(&name, "Name").as_deref(), Some(title));
        assert_eq!(entry(&name, "Exec").as_deref(), Some(program));
        assert_eq!(entry(&name, "Icon").as_deref(), Some(APP));
        // A copy that a desktop kept is not shown once the program is gone.
        assert!(entry(&name, "TryExec").is_some(), "{name}");
    }
    let count = fs::read_dir("packaging")
        .unwrap()
        .filter(|file| {
            let name = file.as_ref().unwrap().file_name();
            name.to_str().unwrap().ends_with(".desktop")
        })
        .count();
    assert_eq!(count, 3);
    assert!(build.contains(r#"for entry in "$app" "$app.Help" "$app.Uninstall"; do"#));
    for installed in [
        "bin/spaceclarity\n",
        "libexec/spaceclarity/administrator\n",
        "libexec/spaceclarity/uninstall\n",
        "\"share/spaceclarity/$text\"\n",
        "SpaceClarity-Help.html",
    ] {
        assert!(build.contains(installed), "{installed}");
    }
    // The Help has this link, and the package the same folder beside it.
    let guide = "Languages/SpaceClarity-Translation-Guide.html";
    assert!(read("SpaceClarity-Help.html").contains(&format!("href=\"{guide}\"")));
    assert!(build.contains(&format!("share/doc/spaceclarity/{guide}\n")));
}

#[test]
fn an_administrator_allows_only_the_program_of_the_package() {
    let program = format!("{LIBEXEC}/administrator");
    let source = read("src/SpaceClarity/Core/administrator/mod.rs");
    assert!(source.contains(&format!("const PROGRAM: &str = \"{program}\";")));
    let policy = read(&format!("packaging/{APP}.policy"));
    assert!(policy.contains(&format!("policykit.exec.path\">{program}</annotate>")));
    assert_eq!(policy.matches(">auth_admin</allow_").count(), 3);
    assert_eq!(policy.matches("<action ").count(), 1);
    let main = read("uninstaller/main.rs");
    assert!(main.contains("const PROGRAM: &str = \"/usr/bin/spaceclarity\";"));
    assert!(main.contains("const PACKAGE: &str = \"spaceclarity\";"));
    assert!(read("packaging/control").starts_with("Package: spaceclarity\n"));
    assert!(read("packaging/spaceclarity.spec").contains("\nName:           spaceclarity\n"));
}

#[test]
fn the_menu_and_the_question_are_in_every_language() {
    let policy = read(&format!("packaging/{APP}.policy"));
    for (code, language) in languages() {
        let desktop = desktop_code(&code);
        assert_eq!(
            entry(APP, &format!("Comment[{desktop}]")).as_deref(),
            Some(&*text(&language, "home", "subtitle")),
            "{code}"
        );
        let uninstall = format!("{APP}.Uninstall");
        assert_eq!(
            entry(&uninstall, &format!("Name[{desktop}]")).as_deref(),
            Some(&*text(&language, "uninstaller", "title")),
            "{code}"
        );
        for (name, key) in [
            (APP.to_owned(), "GenericName"),
            (APP.to_owned(), "Keywords"),
            (format!("{APP}.Help"), "Name"),
        ] {
            assert!(
                entry(&name, &format!("{key}[{desktop}]")).is_some(),
                "{code}"
            );
        }
        for part in ["description", "message"] {
            let start = format!("<{part} xml:lang=\"{desktop}\">");
            assert_eq!(policy.matches(&start).count(), 1, "{code} {part}");
        }
    }
}

#[test]
fn the_instructions_name_the_packages_of_this_version() {
    let version = env!("CARGO_PKG_VERSION");
    let name = format!("SpaceClarity-{version}-Linux-x64");
    for file in ["README.md", "packaging/README.md", "SpaceClarity-Help.html"] {
        let text = read(file);
        for kind in ["deb", "rpm"] {
            assert!(text.contains(&format!("{name}.{kind}")), "{file}: {kind}");
        }
        assert_eq!(
            text.matches("-Linux-x64").count(),
            text.matches(&name).count(),
            "{file} names another version"
        );
    }
    let releases = read(&format!("packaging/{APP}.metainfo.xml"));
    assert!(releases.contains(&format!("<release version=\"{version}\" ")));
    assert!(read("CHANGELOG.md").contains(&format!("\n## {version}")));
}
