//! What was turned off here. Nobody else keeps a list of these, so they
//! couldn't be turned on again without it.
use super::*;

const NAME: &str = "turned-off.axn2";
const KIND: &str = "spaceclarity/turned-off";
const LIMIT: usize = 2 * 1024 * 1024;

/// An entry that was taken out of a menu, with everything that it had.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Taken {
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Switches {
    schema: u32,
    #[serde(default)]
    pub own_services: BTreeSet<String>,
    #[serde(default)]
    pub services: BTreeSet<String>,
    /// Thunar's own actions, which have no switch there.
    #[serde(default)]
    pub actions: Vec<Taken>,
}

fn load_from(dir: &Path) -> io::Result<Switches> {
    match read_doc::<Switches>(&dir.join(NAME), KIND, LIMIT) {
        Ok(found) => {
            version(found.schema)?;
            Ok(found)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Switches {
            schema: SCHEMA,
            ..Default::default()
        }),
        Err(error) => Err(error),
    }
}

fn change_in(dir: &Path, change: impl FnOnce(&mut Switches)) -> io::Result<()> {
    settings_transaction(dir, || {
        let mut all = load_from(dir)?;
        change(&mut all);
        atomic_write(&dir.join(NAME), &encode(&all, KIND, LIMIT)?, true)
    })
}

pub(crate) fn load() -> io::Result<Switches> {
    load_from(&app_dir()?)
}

pub(crate) fn change(change: impl FnOnce(&mut Switches)) -> io::Result<()> {
    change_in(&app_dir()?, change)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_turned_off_is_there_the_next_time() {
        let dir = crate::Core::tests_folder().join(format!("sc-switches-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        assert!(load_from(&dir).unwrap().services.is_empty());
        let text = "<action>\n\t<name>Zip &amp; \"mail\"</name>\n</action>";
        change_in(&dir, |all| {
            all.services.insert("cups.service".into());
            all.actions.push(Taken {
                id: "1600-1".into(),
                text: text.into(),
            });
        })
        .unwrap();
        change_in(&dir, |all| {
            all.own_services.insert("sync.service".into());
        })
        .unwrap();
        let found = load_from(&dir).unwrap();
        assert!(found.services.contains("cups.service"));
        assert!(found.own_services.contains("sync.service"));
        assert_eq!(found.actions[0].text, text);
        // A list that can't be read is never replaced by an empty one.
        fs::write(dir.join(NAME), "nonsense").unwrap();
        assert!(change_in(&dir, |_| ()).is_err());
        assert_eq!(fs::read_to_string(dir.join(NAME)).unwrap(), "nonsense");
        fs::remove_dir_all(dir).unwrap();
    }
}
