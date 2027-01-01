# Translating SpaceClarity

[Project overview](../README.md) · [Language files](../Languages) · [Illustrated offline tutorial](../Languages/SpaceClarity-Translation-Guide.html)

You can translate a single button and see the result on the next launch. An installed SpaceClarity reads the folder `/usr/share/spaceclarity/Languages`, which everybody on the computer shares. Edit a working copy in your home folder. When you are ready to test, copy it there as an administrator:

```sh
sudo cp nl.axn2 /usr/share/spaceclarity/Languages/
```

Then exit SpaceClarity fully and open it again. Keep your working copy, because an update puts back the files that came with the package. A file you added for a new language stays.

If you build SpaceClarity from source, make a folder named `Languages` beside the program, such as `target/release/Languages`. SpaceClarity then reads that folder instead, and you don’t need an administrator. Language files are separate from your settings, history and reports, which stay in your home folder.

## Try a Dutch translation

Create `nl.axn2` with the following contents. If you already have a Dutch translation, keep it and use another copy for this exercise.

```text
axondoc{
  language: {
    code: "nl"
    name: "Nederlands"
    translator: ""
    same_as_english: ["common.details"]
  }

  navigation: {
    home: "Startpagina"
    reports: "Rapporten"
  }

  home: {
    scan_my_pc: "Mijn pc scannen"
    make_room: "Ruimte vrijmaken"
    headline: "Meer ruimte op uw pc"
  }

  common: {
    details: "Details"
  }

  rewind: {
    readings: "{} metingen"
  }
}
```

Save as UTF-8 without a byte order mark. Exit the app from the tray, close report windows and start the app again. Choose **Settings → Application → Language → Nederlands**. The Home button should now read **Mijn pc scannen**. Untranslated labels still appear in English.

The practice file supplies 7 of the 1,215 required entries in SpaceClarity 0.50.7. That leaves 1,208 entries. The percentage still reads 0% because the app rounds down.

## Words to watch

* In `categories`, `cleanup` and `settings`, preserve literal folder names, patterns such as `*.bak`, the `*` and `?` wildcards and the MiB unit.
* Use the word that Linux desktops in your language have for the Trash, and say kernel, package and runtime the way package managers there do.
* In `home`, `cleanup` and `uninstaller`, an administrator is a person whose password the desktop asks for.
* In `disk_atlas`, check the texts for moving files and folders to the Trash. A hard link is one of several names for the same file.
* In `map`, use short names for the categories of the treemap. They are headings in large boxes, in capital letters. `{}` stands for a percentage.
* In `compare`, an older scan is compared with a newer one of the same drive or folder. Check that Grew and Shrank go well with an amount such as +5 GiB.
* In `system`, entries are listed for the file managers Dolphin, Nemo, Caja, GNOME Files and Thunar. Their names stay as they are.
* In `reports`, check that Cleanup History distinguishes a command-line cleanup from a desktop cleanup. Keep terminal switches such as `--clean --preview` unchanged.
* In `navigation`, `health` and `rewind`, check the Drive Health tabs, the SMART status with its reasons, and the folder controls under What Changed? A sector is a small part of a hard disk. Keep SSD endurance estimates distinct from free-space forecasts.
* In `apps` and `duplicates`, distinguish uninstalling apps from moving their leftovers to the Trash, and distinguish a symbolic link from a hard link. Identical folders have the same files in them. Check the confirmation screens before testing any action with real files.

## Translate the remaining entries

Copy [en.axn2](../Languages/en.axn2) to a working folder. Update the language code and name, transfer your translated entries and replace your test file with the expanded version. Keep one file for each language code.

* Translate the text between quotation marks. Keep the section names and keys unchanged.
* Preserve every `{}` placeholder. SpaceClarity fills it in when it displays a count, path or other value.
* Entries under `labels` whose keys start with `count_` are whole phrases for a number and what it counts. The phrase for exactly one, such as `count_file`, is written out with the number 1 and has no placeholder. Word the other phrase so it fits any number. The Russian file uses `"Файлов: {}"`. The same goes for `disk_atlas.one_folder` and `disk_atlas.folder_count`. `costs.summary_one` also has placeholders for the drive, the time and the size, in the same order as in English.
* When a translation intentionally matches English, list its full key in `same_as_english`. The example uses `common.details` because Dutch also uses “Details.”
* Save your changes and restart the app. Select the progress line under the language menu to open **Translation Details**. Check each listed key, then read the translated screens for meaning and fit.

For an unusable entry, SpaceClarity checks the English file in the same folder and then its built-in English text. A complete progress count cannot catch a mistranslation.

A language file can be up to 1 MiB. Each bundled file is under 120 KiB. SpaceClarity skips a larger file without reading it in full, lists it under **Translation Details** as too large and loads every other language as usual.

## Including a language in a release

Add the file to the repository’s [Languages folder](../Languages). The [build script](../build.rs) finds every dictionary there, the packages install all of them, and the tests load each one. Each bundled dictionary must load without problems, provide every key with the same `{}` placeholders as English and appear in the language menu. Canadian French comes first after English, and the other languages follow by name. One test lists the expected menu order, so add the new language code there.

Two more things are in the language of the desktop, not in that of SpaceClarity: the [menu entries](../packaging/io.github.axonnext.SpaceClarity.desktop) and the [question for the password](../packaging/io.github.axonnext.SpaceClarity.policy). Add a line with your language code to each. A [test](../tests/packages.rs) compares them with the dictionaries.

For a language that needs its own characters, see `font` in [localise.rs](../src/SpaceClarity/Core/localise.rs) and the fonts of the result card in [card.rs](../src/SpaceClarity/Controls/card.rs). Run `cargo test` before submitting.

For the illustrated walkthrough, open `Languages/SpaceClarity-Translation-Guide.html` in your browser after downloading the project. The page includes the Dutch practice file and works offline.
