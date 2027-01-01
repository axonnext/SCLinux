//! What a file is, going by its name. Nothing is opened to find out.
use super::{
    BigFile, SpaceMap,
    purpose::{Purpose, purpose},
    system_file,
};
use crate::Core::threads;
use std::collections::HashMap;

/// Files whose names one thread looks at in one go.
const BATCH: usize = 4096;
/// A longer ending isn't an extension, but a part of the name.
const LONGEST: usize = 16;
/// Recordings and TypeScript share an extension. Only a recording is this large.
const RECORDING: u64 = 10 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Kind {
    Video,
    Picture,
    Music,
    Document,
    Archive,
    DiskImage,
    Program,
    Game,
    Development,
    Data,
    Temporary,
    /// The files that the system uses as memory.
    System,
    Other,
}

impl Kind {
    pub(crate) const ALL: [Self; 13] = [
        Self::Video,
        Self::Picture,
        Self::Music,
        Self::Document,
        Self::Archive,
        Self::DiskImage,
        Self::Program,
        Self::Game,
        Self::Development,
        Self::Data,
        Self::Temporary,
        Self::System,
        Self::Other,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Video => "Videos",
            Self::Picture => "Pictures",
            Self::Music => "Music and audio",
            Self::Document => "Documents",
            Self::Archive => "Archives",
            Self::DiskImage => "Disk images",
            Self::Program => "Programs",
            Self::Game => "Game files",
            Self::Development => "Development files",
            Self::Data => "Data files",
            Self::Temporary => "Temporary files and logs",
            Self::System => "System Files",
            Self::Other => "Other files",
        }
    }

    /// The kind that an extension stands for, in small letters.
    fn named(extension: &str) -> Self {
        match extension {
            "mp4" | "m4v" | "mkv" | "webm" | "avi" | "mov" | "qt" | "wmv" | "asf" | "flv"
            | "f4v" | "mpg" | "mpeg" | "mpe" | "m1v" | "m2v" | "mpv" | "vob" | "m2ts" | "mts"
            | "tod" | "3gp" | "3g2" | "ogv" | "ogm" | "rm" | "rmvb" | "divx" | "dv" | "mxf"
            | "braw" | "r3d" | "insv" | "lrv" | "wtv" | "dvr-ms" | "trp" | "y4m" | "hevc"
            | "h264" | "h265" | "264" | "265" | "av1" | "ivf" => Self::Video,

            "jpg" | "jpeg" | "jpe" | "jfif" | "jxl" | "jp2" | "j2k" | "png" | "apng" | "gif"
            | "bmp" | "dib" | "tif" | "tiff" | "webp" | "heic" | "heif" | "hif" | "avif"
            | "svg" | "svgz" | "ico" | "cur" | "psd" | "psb" | "ai" | "eps" | "xcf" | "kra"
            | "clip" | "procreate" | "afphoto" | "afdesign" | "cdr" | "hdr" | "exr" | "raw"
            | "dng" | "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "orf"
            | "rw2" | "raf" | "pef" | "srw" | "x3f" | "3fr" | "iiq" | "erf" | "mrw" | "gpr"
            | "wmf" | "emf" | "pcx" | "xpm" | "ppm" | "pgm" | "pbm" => Self::Picture,

            "mp3" | "flac" | "wav" | "wave" | "m4a" | "m4b" | "m4p" | "aac" | "ogg" | "oga"
            | "opus" | "wma" | "aif" | "aiff" | "aifc" | "alac" | "ape" | "wv" | "mpc" | "ac3"
            | "eac3" | "dts" | "mka" | "mid" | "midi" | "amr" | "au" | "ra" | "caf" | "dsf"
            | "dff" | "tak" | "tta" | "aax" | "cda" | "flp" | "als" | "sf2" | "sfz" | "nki"
            | "nkx" | "ncw" => Self::Music,

            "pdf" | "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "rtf" | "odt" | "ott"
            | "wps" | "wpd" | "pages" | "txt" | "text" | "md" | "markdown" | "rst" | "tex"
            | "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "ods" | "csv" | "tsv"
            | "numbers" | "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" | "odp"
            | "odg" | "one" | "onetoc2" | "onepkg" | "pub" | "vsd" | "vsdx" | "mpp" | "epub"
            | "mobi" | "azw" | "azw3" | "djvu" | "djv" | "cbz" | "cbr" | "cb7" | "xps" | "oxps"
            | "chm" | "indd" | "indb" | "idml" | "afpub" | "msg" | "eml" | "emlx" | "mbox"
            | "pst" | "ost" | "nsf" | "ics" | "vcf" | "dwg" | "dxf" | "dwf" | "rvt" | "rfa"
            | "skp" | "sldprt" | "sldasm" | "step" | "stp" | "ipt" | "iam" | "f3d" | "3dm"
            | "blend" | "stl" | "3mf" => Self::Document,

            "zip" | "zipx" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz" | "tbz2"
            | "xz" | "txz" | "zst" | "tzst" | "lz" | "lz4" | "lzma" | "lzh" | "lha" | "z"
            | "ace" | "arj" | "cab" | "sit" | "sitx" | "cpio" => Self::Archive,

            "iso" | "img" | "ima" | "vhd" | "vhdx" | "avhd" | "avhdx" | "vmdk" | "vdi" | "qcow"
            | "qcow2" | "vmem" | "vmsn" | "wim" | "esd" | "swm" | "dmg" | "nrg" | "mds" | "ccd"
            | "toast" | "ffu" | "vfd" | "daa" | "gho" | "tib" | "tibx" | "mrimg" | "vbk"
            | "vib" | "squashfs" | "sfs" => Self::DiskImage,

            "exe" | "dll" | "msi" | "msix" | "msixbundle" | "appx" | "appxbundle" | "msp"
            | "msu" | "sys" | "drv" | "ocx" | "cpl" | "scr" | "com" | "efi" | "mui" | "ax"
            | "acm" | "tlb" | "winmd" | "pyd" | "node" | "jar" | "apk" | "aab" | "xapk" | "ipa"
            | "so" | "ko" | "dylib" | "bat" | "cmd" | "ps1" | "psm1" | "vbs" | "vsix" | "xpi"
            | "crx" | "wasm" | "deb" | "rpm" | "appimage" | "flatpak" | "flatpakref" | "snap"
            | "run" => Self::Program,

            "pak" | "pck" | "vpk" | "bsa" | "ba2" | "esm" | "esp" | "esl" | "uasset" | "umap"
            | "uexp" | "ubulk" | "uptnl" | "ucas" | "utoc" | "usm" | "upk" | "gcf" | "ncf"
            | "wad" | "bsp" | "forge" | "rpf" | "rpak" | "bundle" | "unity3d" | "assets"
            | "ress" | "resource" | "assetbundle" | "big" | "bif" | "bank" | "fsb" | "fev"
            | "wem" | "bnk" | "dds" | "ktx" | "ktx2" | "tga" | "vtf" | "vmt" | "mdl" | "vvd"
            | "vtx" | "phy" | "cas" | "sb" | "toc" | "psarc" | "arc" | "paz" | "mpq" | "xnb"
            | "pkg" | "gob" | "afs" | "cpk" | "grf" | "gma" | "fpk" | "qar" | "ytd" | "yft"
            | "ymap" | "ydr" | "bik" | "bk2" | "ushaderbytecode" | "nsp" | "xci" | "rvz"
            | "wbfs" | "wux" | "wud" | "cia" | "3ds" | "nds" | "gba" | "chd" | "cso" => Self::Game,

            "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "inl" | "ixx" | "m"
            | "mm" | "cs" | "csproj" | "vb" | "fs" | "java" | "kt" | "kts" | "scala" | "groovy"
            | "gradle" | "go" | "py" | "pyi" | "pyc" | "pyo" | "ipynb" | "js" | "mjs" | "cjs"
            | "jsx" | "ts" | "tsx" | "vue" | "svelte" | "html" | "htm" | "css" | "scss"
            | "sass" | "less" | "php" | "rb" | "pl" | "lua" | "swift" | "dart" | "slint"
            | "sql" | "sh" | "bash" | "asm" | "s" | "glsl" | "hlsl" | "wgsl" | "toml" | "yaml"
            | "yml" | "cmake" | "mk" | "sln" | "vcxproj" | "props" | "targets" | "map" | "lock"
            | "o" | "obj" | "lib" | "a" | "rlib" | "rmeta" | "pdb" | "ilk" | "exp" | "pch"
            | "ipch" | "gch" | "idb" | "iobj" | "ipdb" | "class" | "d" | "tlog" | "dwo"
            | "nupkg" | "whl" | "crate" | "gem" | "egg" | "pack" => Self::Development,

            "db" | "db3" | "sqlite" | "sqlite3" | "db-wal" | "db-shm" | "sqlite-wal"
            | "sqlite-shm" | "mdb" | "accdb" | "mdf" | "ndf" | "ldf" | "dbf" | "edb" | "sdf"
            | "ldb" | "sst" | "rdb" | "dat" | "data" | "bin" | "json" | "jsonl" | "ndjson"
            | "xml" | "cfg" | "conf" | "ini" | "reg" | "plist" | "parquet" | "arrow"
            | "feather" | "orc" | "avro" | "h5" | "hdf5" | "hdf" | "nc" | "npy" | "npz" | "pkl"
            | "pickle" | "pt" | "pth" | "ckpt" | "safetensors" | "gguf" | "ggml" | "onnx"
            | "tflite" | "pb" | "mat" | "rds" | "rdata" | "sav" | "dta" | "las" | "laz" | "shp"
            | "tfrecord" | "idx" | "axn" | "axn2" => Self::Data,

            "tmp" | "temp" | "log" | "log1" | "log2" | "etl" | "evtx" | "evt" | "dmp" | "mdmp"
            | "hdmp" | "wer" | "trace" | "bak" | "old" | "orig" | "backup" | "chk"
            | "crdownload" | "part" | "partial" | "download" | "opdownload" | "swp" | "swo"
            | "cache" | "err" | "stackdump" | "blf" | "regtrans-ms" | "jrs" | "jtx" | "journal" => {
                Self::Temporary
            }

            _ => Self::Other,
        }
    }
}

/// The end of a file's name after its last dot, if it can be an extension.
fn ending(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    let mut start = bytes.len();
    loop {
        let previous = start.checked_sub(1)?;
        match bytes[previous] {
            b'.' => break,
            b'\\' | b'/' => return None,
            letter if letter.is_ascii_alphanumeric() || b"_-~+$#!".contains(&letter) => (),
            _ => return None,
        }
        start = previous;
        if bytes.len() - start > LONGEST {
            return None;
        }
    }
    // A name that only begins with a dot has no extension.
    let named = start > 1 && !matches!(bytes[start - 2], b'\\' | b'/');
    (named && start < bytes.len())
        .then(|| unversioned(path, start))
        .flatten()
}

/// Libraries have their version after the extension, and the modules of a
/// kernel how they are compressed. Other numbers with a hyphen aren't one, such
/// as the end of `vmlinuz-6.8.0-45-generic`.
fn unversioned(path: &str, start: usize) -> Option<&str> {
    let ending = &path[start..];
    if ending.starts_with(|first: char| first.is_ascii_digit()) {
        let name = &path[path.rfind('/').map_or(0, |at| at + 1)..];
        let version = |rest: &str| rest.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if let Some((before, rest)) = name.rsplit_once(".so.")
            && !before.is_empty()
            && version(rest)
        {
            let at = path.len() - rest.len() - 3;
            return Some(&path[at..at + 2]);
        }
        return (!ending.contains('-')).then_some(ending);
    }
    if matches!(ending, "zst" | "xz" | "gz") && path[..start - 1].ends_with(".ko") {
        return Some(&path[start - 3..start - 1]);
    }
    Some(ending)
}

/// A file's extension in small letters, kept without an allocation.
struct Extension([u8; LONGEST], usize);

impl Extension {
    fn of(path: &str) -> Self {
        let mut small = Self([0; LONGEST], 0);
        if let Some(ending) = ending(path) {
            small.1 = ending.len();
            small.0[..small.1].copy_from_slice(ending.as_bytes());
            small.0.make_ascii_lowercase();
        }
        small
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0[..self.1]).unwrap_or_default()
    }
}

/// A file's extension in small letters. Empty if it has none.
pub(crate) fn extension(path: &str) -> String {
    Extension::of(path).as_str().to_owned()
}

/// The type of every recorded file, its kind and its extension, and what it is
/// for.
#[derive(Default)]
pub(crate) struct FileTypes {
    types: Vec<(Kind, String)>,
    /// The position in `types` of every file on the map's list.
    files: Vec<u32>,
    purposes: Vec<Purpose>,
}

/// Files whose extension alone would be misleading.
fn special(root: &str, path: &str, bytes: u64, extension: &str) -> Option<Kind> {
    match extension {
        "sys" if system_file(root, path) => Some(Kind::System),
        "ts" if bytes >= RECORDING => Some(Kind::Video),
        // Their places are short, so few paths are compared.
        "" | "img" if path.len() <= LONGEST && system_file(root, path) => Some(Kind::System),
        "" if among_programs(path) => Some(Kind::Program),
        _ => None,
    }
}

/// Whether a file is directly in a folder for programs, which have no extension
/// on Linux.
fn among_programs(path: &str) -> bool {
    let folder = path.rfind('/').map_or("", |end| &path[..end]);
    let name = &folder[folder.rfind('/').map_or(0, |at| at + 1)..];
    matches!(name, "bin" | "sbin" | "libexec" | "games") && !folder.starts_with("/var/")
}

/// The kind of a single file on the drive or in the folder `root`.
pub(crate) fn kind_of(root: &str, path: &str, bytes: u64) -> Kind {
    let small = Extension::of(path);
    let extension = small.as_str();
    special(root, path, bytes, extension).unwrap_or_else(|| Kind::named(extension))
}

impl FileTypes {
    pub(crate) fn new(map: &SpaceMap) -> Self {
        let mut found = Self {
            types: Vec::new(),
            files: Vec::with_capacity(map.largest.len()),
            purposes: Vec::with_capacity(map.largest.len()),
        };
        let mut known = HashMap::new();
        let Ok(()) = threads::batches(
            &map.largest,
            BATCH,
            |files| Self::batch(&map.root, files),
            |batch: Self| {
                let places: Vec<u32> = batch
                    .types
                    .into_iter()
                    .map(|name| {
                        *known.entry(name).or_insert_with_key(|name| {
                            found.types.push(name.clone());
                            found.types.len() as u32 - 1
                        })
                    })
                    .collect();
                found
                    .files
                    .extend(batch.files.iter().map(|&place| places[place as usize]));
                found.purposes.extend(batch.purposes);
                Ok::<_, std::convert::Infallible>(())
            },
        );
        found
    }

    fn batch(root: &str, files: &[BigFile]) -> Self {
        let mut types: Vec<(Kind, String)> = Vec::new();
        let mut known: HashMap<String, (Kind, u32)> = HashMap::new();
        let places: Vec<u32> = files
            .iter()
            .map(|file| {
                let small = Extension::of(&file.path);
                let extension = small.as_str();
                let special = special(root, &file.path, file.bytes, extension);
                if let (None, Some(&(_, place))) = (special, known.get(extension)) {
                    return place;
                }
                let kind = special.unwrap_or_else(|| Kind::named(extension));
                // Few files are an exception, so few names are looked through.
                let place = types
                    .iter()
                    .position(|(other, name)| *other == kind && name == extension)
                    .unwrap_or_else(|| {
                        types.push((kind, extension.to_owned()));
                        types.len() - 1
                    }) as u32;
                if special.is_none() {
                    known.insert(extension.to_owned(), (kind, place));
                }
                place
            })
            .collect();
        let purposes = files
            .iter()
            .zip(&places)
            .map(|(file, &place)| purpose(&file.path, file.bytes, types[place as usize].0))
            .collect();
        Self {
            types,
            files: places,
            purposes,
        }
    }

    /// The kinds and extensions there are, in no order.
    pub(crate) fn types(&self) -> &[(Kind, String)] {
        &self.types
    }

    /// The position in `types` of a file on the map's list.
    pub(crate) fn of(&self, file: usize) -> Option<usize> {
        self.files.get(file).map(|&place| place as usize)
    }

    pub(crate) fn kind(&self, file: usize) -> Kind {
        self.of(file)
            .and_then(|place| self.types.get(place))
            .map_or(Kind::Other, |&(kind, _)| kind)
    }

    pub(crate) fn purpose(&self, file: usize) -> Purpose {
        self.purposes.get(file).copied().unwrap_or(Purpose::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::{super::purpose::purpose_of, *};

    fn map(files: &[(&str, u64)]) -> SpaceMap {
        SpaceMap {
            root: "/".into(),
            largest: files
                .iter()
                .map(|&(path, bytes)| BigFile {
                    path: path.into(),
                    bytes,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn extensions_come_from_the_name_alone() {
        for (path, expected) in [
            ("/a/Clip.MP4", "mp4"),
            ("/a.b/plain", ""),
            ("/a/.gitignore", ""),
            ("/home/user/.config.json", "json"),
            ("/a/archive.tar.gz", "gz"),
            ("/a/name.", ""),
            ("/a/Report.final version", ""),
            ("/a/Отчёт.файл", ""),
            ("/a/file.averyveryverylongending", ""),
            ("/a/file.sixteen_letters_", "sixteen_letters_"),
            ("/", ""),
            ("x.y", "y"),
            (".y", ""),
            ("", ""),
            ("/usr/lib/libssl.so.3", "so"),
            ("/usr/lib/libstdc++.so.6.0.33", "so"),
            ("/usr/lib/libLLVM.so.18.1", "so"),
            ("/home/me/.so.3", "3"),
            ("/home/me/notes.so.long ago", ""),
            ("/usr/share/man/man1/ls.1", "1"),
            ("/var/log/syslog.1", "1"),
            ("/lib/modules/6.8/kernel/fs/btrfs.ko.zst", "ko"),
            ("/home/me/btrfs.tar.zst", "zst"),
            ("/boot/vmlinuz-6.8.0-45-generic", ""),
            ("/boot/System.map-6.8.0-45-generic", ""),
        ] {
            assert_eq!(Extension::of(path).as_str(), expected, "{path}");
        }
    }

    #[test]
    fn every_file_has_one_type_that_batches_agree_on() {
        let mut files = vec![
            ("/swap.img", 9_000_000_000),
            ("/usr/lib/modules/disk.ko", 90_000),
            ("/TV/Evening.ts", 4_000_000_000),
            ("/web/index.ts", 4_000),
            ("/TV/Morning.TS", 3_000_000_000),
            ("/web/LICENSE", 1_000),
        ];
        files.extend(std::iter::repeat_n(("/web/page.html", 10), 9_000));
        files.push(("/last.ts", 5));
        let map = map(&files);
        let types = threads::with_threads(4, || FileTypes::new(&map));
        let of = |file: usize| {
            let (kind, extension) = &types.types()[types.of(file).unwrap()];
            assert_eq!(*kind, types.kind(file));
            (*kind, extension.as_str())
        };
        assert_eq!(of(0), (Kind::System, "img"));
        assert_eq!(of(1), (Kind::Program, "ko"));
        assert_eq!(of(2), (Kind::Video, "ts"));
        assert_eq!(of(3), (Kind::Development, "ts"));
        assert_eq!(types.of(4), types.of(2));
        assert_eq!(of(5), (Kind::Other, ""));
        assert_eq!(types.of(files.len() - 1), types.of(3));
        assert_eq!(types.of(files.len()), None);
        // A file that is looked at on its own is of the same kind.
        for (file, &(path, bytes)) in files.iter().enumerate() {
            assert_eq!(kind_of(&map.root, path, bytes), types.kind(file));
            assert_eq!(purpose_of(&map.root, path, bytes), types.purpose(file));
        }
        assert_eq!(types.types().len(), 6);
        assert_eq!(types.files.len(), files.len());
        assert_eq!(types.purpose(0), Purpose::System);
        assert_eq!(types.purpose(2), Purpose::Videos);
        assert_eq!(types.purpose(files.len()), Purpose::Other);
    }

    #[test]
    fn kinds_are_listed_in_the_order_of_their_numbers() {
        for (number, kind) in Kind::ALL.into_iter().enumerate() {
            assert_eq!(kind as usize, number);
        }
        assert_eq!(Kind::named("safetensors"), Kind::Data);
        assert_eq!(Kind::named("MP4"), Kind::Other);
    }

    #[test]
    fn programs_on_linux_go_by_their_folder() {
        for (path, expected) in [
            ("/usr/bin/bash", Kind::Program),
            ("/usr/sbin/fsck", Kind::Program),
            ("/usr/libexec/gvfsd", Kind::Program),
            ("/home/me/bin/tool", Kind::Program),
            ("/usr/bin/script.py", Kind::Development),
            ("/usr/lib/x86_64-linux-gnu/libc.so.6", Kind::Program),
            ("/home/me/Downloads/app.AppImage", Kind::Program),
            ("/home/me/Downloads/app_1.2_amd64.deb", Kind::Program),
            ("/home/me/bin", Kind::Other),
            ("/home/me/LICENSE", Kind::Other),
            ("/swapfile", Kind::System),
            ("/swap.img", Kind::System),
            ("/swap/swapfile", Kind::System),
            ("/home/me/swap.img", Kind::DiskImage),
            ("/var/log/journal/1a2b/system.journal", Kind::Temporary),
        ] {
            assert_eq!(kind_of("/", path, 9), expected, "{path}");
        }
        assert_eq!(kind_of("/mnt/data", "/mnt/data/swapfile", 9), Kind::Other);
    }
}
