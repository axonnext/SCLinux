//! The drives of this computer, as Linux and UDisks describe them. UDisks asks
//! a drive for its condition now and then, but not one that is asleep, and
//! keeps what it said. Nothing here makes a hard disk start its motor.
use super::{Condition, Counter, Device, MAX_DEVICES, condition, condition::Bus, smart};
use crate::Core::{administrator, platform::drives};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use zbus::{
    blocking::{Connection, connection::Builder},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

/// What stands between the places of a drive and its name.
const GAP: &str = "   ·   ";

type Properties = HashMap<String, OwnedValue>;
type Found = (Condition, condition::Endurance);

fn number(value: &OwnedValue) -> Option<u64> {
    match **value {
        Value::U8(number) => Some(number.into()),
        Value::U16(number) => Some(number.into()),
        Value::U32(number) => Some(number.into()),
        Value::U64(number) => Some(number),
        Value::I16(number) => number.try_into().ok(),
        Value::I32(number) => number.try_into().ok(),
        Value::I64(number) => number.try_into().ok(),
        _ => None,
    }
}

fn text(value: &OwnedValue) -> Option<String> {
    let text: &str = value.downcast_ref().ok()?;
    plain(text)
}

/// A name that can be shown on one line.
fn plain(text: &str) -> Option<String> {
    let words: Vec<_> = text.split_whitespace().collect();
    let text: String = words.join(" ").chars().take(100).collect();
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

/// The service that looks after the drives of nearly every desktop.
struct Service {
    bus: Connection,
    objects: HashMap<OwnedObjectPath, HashMap<String, Properties>>,
}

impl Service {
    const NAME: &str = "org.freedesktop.UDisks2";
    const TOP: &str = "/org/freedesktop/UDisks2";

    fn connect() -> Option<Self> {
        let limit = Duration::from_secs(5);
        let bus = Builder::system().ok()?.method_timeout(limit).build().ok()?;
        let manager = "org.freedesktop.DBus.ObjectManager";
        let answer = bus.call_method(
            Some(Self::NAME),
            Self::TOP,
            Some(manager),
            "GetManagedObjects",
            &(),
        );
        let objects = answer.ok()?.body().deserialize().ok()?;
        Some(Self { bus, objects })
    }

    /// What it knows about a whole drive, such as `sda`.
    fn drive(&self, name: &str) -> Option<(&OwnedObjectPath, &HashMap<String, Properties>)> {
        let block = format!("{}/block_devices/{name}", Self::TOP);
        let block = OwnedObjectPath::try_from(block).ok()?;
        let block = self
            .objects
            .get(&block)?
            .get("org.freedesktop.UDisks2.Block")?;
        let Value::ObjectPath(drive) = &**block.get("Drive")? else {
            return None;
        };
        let drive = OwnedObjectPath::from(drive.to_owned());
        self.objects.get_key_value(&drive)
    }

    fn attributes<T>(&self, drive: &OwnedObjectPath, interface: &str) -> Option<T>
    where
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let options = HashMap::<&str, Value>::new();
        let answer = self.bus.call_method(
            Some(Self::NAME),
            drive,
            Some(interface),
            "SmartGetAttributes",
            &(options,),
        );
        answer.ok()?.body().deserialize().ok()
    }

    /// What the drive said when UDisks asked it last.
    fn condition(&self, disk: &Disk) -> Option<Found> {
        const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
        const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
        let (path, interfaces) = self.drive(&disk.name)?;
        if let Some(own) = interfaces.get(NVME) {
            let attributes: Properties = self.attributes(path, NVME)?;
            return condition::nvme(&nvme_page(own, &attributes)?);
        }
        let own = interfaces.get(ATA)?;
        // Zero says that it was never asked.
        number(own.get("SmartUpdated")?).filter(|&at| at > 0)?;
        let failing = own
            .get("SmartFailing")
            .is_some_and(|value| **value == Value::Bool(true));
        let attributes: Vec<Attribute> = self.attributes(path, ATA)?;
        let kind = disk.kind();
        condition::ata(
            failing,
            &ata_table(&attributes),
            &disk.model,
            kind,
            disk.sector,
        )
    }
}

/// A number, a name, signs, its value, the lowest one so far, the limit, what
/// it means, and the unit of that.
type Attribute = (u8, String, u16, i32, i32, i32, i64, i32, Properties);

/// The table of a drive with a SATA cable, as it would have sent it. UDisks
/// has already found out what the numbers mean.
fn ata_table(attributes: &[Attribute]) -> Vec<u8> {
    const MILLISECONDS: i32 = 2;
    const MILLIKELVIN: i32 = 4;
    let rows = attributes.iter().filter_map(|attribute| {
        let &(id, _, _, value, .., meaning, unit, _) = attribute;
        let count = match (id, unit) {
            (_, MILLISECONDS) => meaning / 3_600_000,
            (_, MILLIKELVIN) => meaning / 1000 - 273,
            // Nobody else knows the units of these.
            (241 | 246, _) => 0,
            _ => meaning,
        };
        let left = u8::try_from(value).unwrap_or(0);
        Some((id, left, u64::try_from(count).ok()?))
    });
    condition::table(rows)
}

/// The same for the table of an NVMe drive.
fn nvme_page(own: &Properties, attributes: &Properties) -> Option<Vec<u8>> {
    let from = |list: &Properties, name| list.get(name).and_then(number);
    from(own, "SmartUpdated").filter(|&at| at > 0)?;
    let warnings: Vec<String> = own
        .get("SmartCriticalWarning")
        .and_then(|list| list.try_clone().ok())
        .and_then(|list| list.try_into().ok())
        .unwrap_or_default();
    let names = [
        "spare",
        "temperature",
        "degraded",
        "readonly",
        "volatile_mem",
        "pmr_readonly",
    ];
    let bits = names
        .iter()
        .enumerate()
        .filter(|(_, name)| warnings.iter().any(|w| w == *name));
    let small = |name| from(attributes, name).and_then(|value| u8::try_from(value).ok());
    let mut page = vec![0; 512];
    page[0] = bits.fold(0, |all, (bit, _)| all | 1 << bit);
    let kelvin = from(own, "SmartTemperature").and_then(|value| u16::try_from(value).ok());
    page[1..3].copy_from_slice(&kelvin.unwrap_or(0).to_le_bytes());
    page[3] = small("avail_spare")?;
    page[4] = small("spare_thresh")?;
    page[5] = small("percent_used")?;
    for (at, value) in [
        (
            32,
            from(attributes, "total_data_read").map(|bytes| bytes / 512_000),
        ),
        (
            48,
            from(attributes, "total_data_written").map(|bytes| bytes / 512_000),
        ),
        (112, from(attributes, "power_cycles")),
        (128, from(own, "SmartPowerOnHours")),
        (160, from(attributes, "media_errors")),
    ] {
        page[at..at + 8].copy_from_slice(&value.unwrap_or(0).to_le_bytes());
    }
    Some(page)
}

/// A whole drive, such as `sda`, and where its parts are mounted.
struct Disk {
    name: String,
    /// Where Linux describes it.
    folder: PathBuf,
    places: BTreeSet<String>,
    model: String,
    serial: String,
    bus: Bus,
    /// Whether it turns, and whether it wants to know which blocks are free.
    moves: Option<bool>,
    trims: Option<bool>,
    sector: u64,
}

fn line(path: PathBuf) -> Option<String> {
    plain(&fs::read_to_string(path).ok()?)
}

/// What udev found out about a device. Linux itself only knows the first 16
/// letters of most names.
fn by_udev(folder: &Path) -> HashMap<String, String> {
    let list = line(folder.join("dev"))
        .and_then(|number| fs::read_to_string(format!("/run/udev/data/b{number}")).ok());
    list.iter()
        .flat_map(|list| list.lines())
        .filter_map(|line| line.strip_prefix("E:")?.split_once('='))
        .filter_map(|(key, value)| Some((key.to_owned(), plain(value)?)))
        .collect()
}

impl Disk {
    fn new(folder: PathBuf, service: Option<&Service>) -> Option<Self> {
        let name = folder.file_name()?.to_str()?.to_owned();
        let udev = by_udev(&folder);
        let udisks = service
            .and_then(|service| service.drive(&name))
            .and_then(|(_, interfaces)| interfaces.get("org.freedesktop.UDisks2.Drive"));
        let udisks = |key: &str| udisks.and_then(|properties| properties.get(key));
        let model = udisks("Model")
            .and_then(text)
            .or_else(|| udev.get("ID_MODEL").map(|model| model.replace('_', " ")))
            .or_else(|| line(folder.join("device/model")))
            .unwrap_or_else(|| name.clone());
        // Without its own number, nobody knows whether it is still the same one.
        let serial = udisks("Serial")
            .and_then(text)
            .or_else(|| udev.get("ID_SERIAL_SHORT").cloned())
            .or_else(|| line(folder.join("device/serial")))
            .or_else(|| line(folder.join("serial")))?;
        let way = folder.to_string_lossy();
        let bus = if ["nvme", "mmcblk"]
            .iter()
            .any(|chips| name.starts_with(chips))
        {
            Bus::Memory
        } else if way.contains("/usb") {
            Bus::Usb
        } else if way.contains("/ata") {
            Bus::Cable
        } else {
            Bus::Other
        };
        let yes = |path: &str| line(folder.join(path)).map(|value| value != "0");
        // Linux takes every drive in a USB case for a hard disk.
        let turns = udisks("RotationRate").and_then(|value| match **value {
            Value::I32(rate) if rate >= 0 => Some(rate > 0),
            _ => None,
        });
        let moves =
            turns.or_else(|| yes("queue/rotational").filter(|&moves| bus != Bus::Usb || !moves));
        let sector = line(folder.join("queue/logical_block_size"))
            .and_then(|size| size.parse().ok())
            .filter(|size| matches!(size, 512 | 4096));
        Some(Self {
            name,
            places: BTreeSet::new(),
            model,
            serial,
            bus,
            moves,
            trims: yes("queue/discard_max_bytes"),
            sector: sector.unwrap_or(512),
            folder,
        })
    }

    fn kind(&self) -> super::Kind {
        condition::kind(self.bus, self.moves, self.trims, &self.model)
    }

    /// The temperature that Linux itself can read.
    fn temperature(&self) -> Option<i32> {
        let device = self.folder.join("device");
        let inside = |folder: &Path| {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            let named = entries.filter(|e| e.file_name().to_string_lossy().starts_with("hwmon"));
            named.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        let sensors = inside(&device).into_iter().flat_map(|found| {
            let mut all = inside(&found);
            all.push(found);
            all
        });
        let value = |sensor: PathBuf| -> Option<i32> {
            let thousandths: i32 = line(sensor.join("temp1_input"))?.parse().ok()?;
            condition::degrees(thousandths / 1000)
        };
        sensors.into_iter().find_map(value)
    }

    /// What was written since the computer was started.
    fn since_start(&self, at: u64, boot: u64) -> Option<Counter> {
        Some(Counter {
            at,
            written: sectors(&line(self.folder.join("stat"))?)?.checked_mul(512)?,
            boot,
            used: None,
        })
    }

    fn device(self, service: Option<&Service>, at: u64, boot: u64) -> Option<Device> {
        let kind = self.kind();
        let asked = administrator::drive(&self.name)
            .and_then(|answer: smart::Answer| match answer {
                smart::Answer::Nvme(page) => condition::nvme(&page),
                smart::Answer::Ata(failing, table) => {
                    condition::ata(failing, &table, &self.model, kind, self.sector)
                }
            })
            .or_else(|| service.and_then(|service| service.condition(&self)));
        let (mut condition, endurance) = asked.unwrap_or_default();
        condition.temperature = condition.temperature.or_else(|| self.temperature());
        let counted = endurance.written.map(|written| Counter {
            at,
            written,
            boot: 0,
            used: endurance.used,
        });
        let sample = counted.or_else(|| self.since_start(at, boot))?;
        // The serial number itself isn't kept.
        let bytes = self.model.bytes().chain([0]).chain(self.serial.bytes());
        let tag = bytes.fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let places: Vec<_> = self.places.into_iter().collect();
        Some(Device {
            id: format!("{tag:016x}"),
            label: shortened(&places.join(", "), &self.model),
            tbw: 0,
            kind,
            condition: Some(condition),
            samples: vec![sample],
        })
    }
}

/// The places of a drive and its name, as long as there is room for them.
fn shortened(places: &str, model: &str) -> String {
    let mut label = format!("{places}{GAP}{model}");
    while label.len() > super::LABEL {
        label.pop();
    }
    label
}

/// The sectors that were written, among the numbers that Linux has for a
/// drive. They always have 512 bytes.
fn sectors(numbers: &str) -> Option<u64> {
    numbers.split_whitespace().nth(6)?.parse().ok()
}

/// When the computer was started.
fn started(numbers: &str) -> Option<u64> {
    let line = numbers
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?;
    line.trim().parse().ok().filter(|&at| at > 0)
}

/// The whole drives that the files of a drive are on.
fn below(drive: &drives::Drive) -> BTreeSet<PathBuf> {
    let mut devices: Vec<_> = drives::device_folder(&drive.source).into_iter().collect();
    // Btrfs can spread its files over several drives by itself.
    if drive.kind == "btrfs"
        && let Some(number) = drives::uuid(drive)
    {
        let list = fs::read_dir(format!("/sys/fs/btrfs/{number}/devices"));
        let links = list.into_iter().flatten().flatten();
        devices.extend(links.filter_map(|link| fs::canonicalize(link.path()).ok()));
    }
    devices
        .iter()
        .flat_map(|device| drives::whole_drives(device))
        .collect()
}

pub(super) fn read(at: u64) -> Vec<Device> {
    let mut found = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for drive in drives::all().iter().filter(|drive| !drive.network) {
        let place = drive.place.to_string_lossy();
        for folder in below(drive) {
            found
                .entry(folder)
                .or_default()
                .insert(place.clone().into_owned());
        }
    }
    // Memory sticks and cards come and go.
    found.retain(|folder, _| line(folder.join("removable")).is_none_or(|value| value == "0"));
    if found.is_empty() {
        return Vec::new();
    }
    let service = Service::connect();
    let boot = fs::read_to_string("/proc/stat").ok();
    let boot = boot.and_then(|numbers| started(&numbers)).unwrap_or(1);
    let disks = found.into_iter().filter_map(|(folder, places)| {
        let disk = Disk::new(folder, service.as_ref())?;
        Disk { places, ..disk }.device(service.as_ref(), at, boot)
    });
    disks.take(MAX_DEVICES).collect()
}

#[cfg(test)]
mod tests {
    use super::{super::*, *};

    fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
        value.into().try_to_owned().unwrap()
    }

    fn attribute(id: u8, value: i32, meaning: i64, unit: i32) -> Attribute {
        (
            id,
            String::new(),
            0,
            value,
            value,
            0,
            meaning,
            unit,
            HashMap::new(),
        )
    }

    #[test]
    fn the_attributes_of_udisks_become_the_table_of_the_drive() {
        let attributes = [
            attribute(5, 100, 8, 3),
            attribute(9, 72, 21_460 * 3_600_000, 2),
            attribute(12, 100, 812, 1),
            attribute(177, 93, 71, 1),
            attribute(194, 64, 309_150, 4),
            attribute(197, 100, 0, 3),
            attribute(198, 100, 0, 3),
            attribute(241, 99, 123_456, 7),
            attribute(1, 100, -1, 0),
        ];
        let table = ata_table(&attributes);
        let read = |model, kind| condition::ata(false, &table, model, kind, 512).unwrap();
        let (found, endurance) = read("ST4000DM004", Kind::Disk);
        assert_eq!(found.verdict, Verdict::Replaced);
        assert_eq!((found.temperature, found.hours), (Some(36), Some(21_460)));
        assert_eq!((found.starts, found.replaced), (Some(812), Some(8)));
        assert_eq!((found.waiting, found.unreadable), (Some(0), Some(0)));
        assert_eq!(endurance.written, None);
        let (_, endurance) = read("Samsung SSD 870 EVO", Kind::Solid);
        assert_eq!((endurance.written, endurance.used), (None, Some(7)));
    }

    #[test]
    fn the_numbers_of_an_nvme_drive_become_its_page() {
        let list = |entries: Vec<(&str, OwnedValue)>| -> Properties {
            entries
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect()
        };
        let own = |updated: u64, warnings: Vec<&str>| {
            list(vec![
                ("SmartUpdated", owned(updated)),
                ("SmartTemperature", owned(314u16)),
                ("SmartPowerOnHours", owned(6_214u64)),
                ("SmartCriticalWarning", owned(warnings)),
            ])
        };
        let attributes = list(vec![
            ("avail_spare", owned(100u8)),
            ("spare_thresh", owned(10u8)),
            ("percent_used", owned(14u8)),
            ("total_data_read", owned(102_400_000_000_000u64)),
            ("total_data_written", owned(76_800_000_000_000u64)),
            ("power_cycles", owned(1_830u64)),
            ("media_errors", owned(0u64)),
        ]);
        let page = nvme_page(&own(1, vec![]), &attributes).unwrap();
        let (found, endurance) = condition::nvme(&page).unwrap();
        assert_eq!(found.verdict, Verdict::Good);
        assert_eq!((found.temperature, found.spare), (Some(41), Some(100)));
        assert_eq!((found.hours, found.starts), (Some(6_214), Some(1_830)));
        assert_eq!(found.read, Some(102_400_000_000_000));
        assert_eq!(endurance.written, Some(76_800_000_000_000));
        assert_eq!(endurance.used, Some(14));
        let verdict = |warnings| {
            let page = nvme_page(&own(1, warnings), &attributes).unwrap();
            condition::nvme(&page).unwrap().0.verdict
        };
        assert_eq!(verdict(vec!["temperature"]), Verdict::Hot);
        assert_eq!(verdict(vec!["spare", "readonly"]), Verdict::ReadOnly);
        assert_eq!(verdict(vec!["degraded"]), Verdict::Failing);
        // It was never asked, or an older UDisks doesn't say all of it.
        assert!(nvme_page(&own(0, vec![]), &attributes).is_none());
        assert!(nvme_page(&own(1, vec![]), &list(vec![])).is_none());
    }

    #[test]
    fn what_linux_counts_is_read_from_its_lists() {
        let stat = " 84911 30212 6710234 51022 120991 80112 9034512 90012 0 77120 141034 0 0 0 0";
        assert_eq!(sectors(stat), Some(9_034_512));
        assert_eq!(sectors("1 2 3"), None);
        assert_eq!(
            started("cpu 1 2\nbtime 1796514888\nprocesses 7\n"),
            Some(1_796_514_888)
        );
        assert_eq!(started("cpu 1 2\n"), None);
        assert_eq!(
            plain("  Samsung  SSD 870 \n").as_deref(),
            Some("Samsung SSD 870")
        );
        assert_eq!(plain("\n"), None);
        assert_eq!(plain("a\u{7}b"), None);
    }

    #[test]
    fn a_label_has_the_places_first_and_is_never_too_long() {
        let label = shortened("/, /home", "Samsung SSD 990 PRO 2TB");
        assert_eq!(label, "/, /home   ·   Samsung SSD 990 PRO 2TB");
        let long = shortened(&"/media/me/Disk é, ".repeat(20), "Name");
        assert!(long.len() <= super::super::LABEL);
        // Every drive of this computer that is found can be kept.
        let found = read(1_796_514_888);
        assert!(valid(&found));
    }
}
