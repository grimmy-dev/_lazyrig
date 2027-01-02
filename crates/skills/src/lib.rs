//! The user's skills: folders that each hold a `SKILL.md`, shared with other agent tools. Read on use, so a new
//! one counts at once. Sync and blocking.

mod head;

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use head::Head;
use lazyrig_disk::paths::{self, Name};

/// The file that makes a folder a skill.
const FILE: &str = "SKILL.md";
/// The folder under the user's home where other agent tools keep skills too.
const SHARED: &str = ".agents/skills";
/// Largest `SKILL.md`. Each turn sends all of a loaded one.
const FILE_MAX: u64 = 64 << 10;

/// Why a skill cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    /// The OS refused.
    #[error("cannot be read: {}", .0.kind())]
    Read(#[from] io::Error),
    /// Its `SKILL.md` leads out of its folder. A skill from the network could name a key that way.
    #[error("its {FILE} is a link to another place")]
    OtherPlace,
    /// Its `SKILL.md` is a folder or a pipe.
    #[error("its {FILE} is not a file")]
    NotAFile,
    /// Its `SKILL.md` is too large to send with each turn.
    #[error("its {FILE} is larger than {} KiB", FILE_MAX >> 10)]
    TooLarge,
}

/// One skill in a list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Skill {
    /// The name of its folder: `a-z 0-9 _ -`.
    pub name: Name,
    /// What it is for, on one line. Says why when it cannot be read.
    pub about: String,
    /// The model must not load it by itself.
    pub only_user: bool,
}

/// A skill, read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Loaded {
    /// Its row in the list.
    pub skill: Skill,
    /// The instructions for the model, and where the other files of the skill are.
    pub text: String,
}

/// The folder of skills.
#[derive(Clone, Debug)]
pub struct Skills {
    dir: PathBuf,
}

impl Skills {
    /// The skills in lazyrig's `home`.
    #[must_use]
    pub fn at(home: &Path) -> Self {
        Self {
            dir: paths::data_dir(home).join("skills"),
        }
    }

    /// Makes the folder a link to the shared one in `user_home`, when that one exists. A folder with something in
    /// it stays as it is.
    ///
    /// # Errors
    /// Fails when the link cannot be made.
    pub fn link_shared(&self, user_home: &Path) -> io::Result<()> {
        let shared = user_home.join(SHARED);
        if !shared.is_dir() {
            return Ok(());
        }
        match fs::symlink_metadata(&self.dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            // Removes an empty folder only.
            Ok(meta) if meta.is_dir() => match fs::remove_dir(&self.dir) {
                Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => return Ok(()),
                // Another lazyrig was first.
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                removed => removed?,
            },
            Ok(_) => return Ok(()),
        }
        match symlink(shared, &self.dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            linked => linked,
        }
    }

    /// Every skill, by name. A folder with no `SKILL.md`, or with a name that is not plain, is no skill.
    ///
    /// # Errors
    /// Fails when the folder is there and cannot be read.
    pub fn list(&self) -> io::Result<Vec<Skill>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut skills = Vec::new();
        for entry in entries {
            let entry = entry?.file_name();
            let Some(Ok(name)) = entry.to_str().map(Name::try_from) else {
                continue;
            };
            match self.read(&name) {
                Ok(None) => {}
                Ok(Some(loaded)) => skills.push(loaded.skill),
                // Shown, so the user learns why it does not work.
                Err(why) => skills.push(Skill {
                    name,
                    about: format!("({why})"),
                    only_user: true,
                }),
            }
        }
        skills.sort_unstable_by(|a, b| a.name.as_ref().cmp(b.name.as_ref()));
        Ok(skills)
    }

    /// Reads the skill `name`. `None` when there is none.
    ///
    /// # Errors
    /// See [`SkillError`].
    pub fn load(&self, name: &str) -> Result<Option<Loaded>, SkillError> {
        match Name::try_from(name) {
            Ok(name) => self.read(&name),
            Err(_) => Ok(None),
        }
    }

    fn read(&self, name: &Name) -> Result<Option<Loaded>, SkillError> {
        let found = |path: PathBuf| match path.canonicalize() {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                Ok(None)
            }
            real => real.map(Some),
        };
        let Some(dir) = found(self.dir.join(name.as_ref()))? else {
            return Ok(None);
        };
        let Some(path) = found(dir.join(FILE))? else {
            return Ok(None);
        };
        if !path.starts_with(&dir) {
            return Err(SkillError::OtherPlace);
        }
        // Before the open: a pipe would wait for a writer forever.
        if !fs::metadata(&path)?.is_file() {
            return Err(SkillError::NotAFile);
        }
        let mut bytes = Vec::new();
        File::open(&path)?
            .take(FILE_MAX + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > FILE_MAX {
            return Err(SkillError::TooLarge);
        }

        let text = String::from_utf8_lossy(&bytes);
        let (Head { about, only_user }, body) = head::split(&text);
        let mut text = body.trim().to_owned();
        if fs::read_dir(&dir)?.count() > 1 {
            text.push_str("\n\nThe other files of this skill are in ");
            text.push_str(&dir.to_string_lossy());
        }
        let skill = Skill {
            name: name.clone(),
            about,
            only_user,
        };
        Ok(Some(Loaded { skill, text }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(dir.join(name).join(FILE), text).unwrap();
    }

    #[test]
    fn the_shared_folder_is_used_in_place_and_an_own_one_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, user) = (tmp.path().join("root"), tmp.path().join("user"));
        let own = paths::data_dir(&root).join("skills");
        fs::create_dir_all(&own).unwrap();
        let skills = Skills::at(&root);
        // Nothing is shared yet.
        skills.link_shared(&user).unwrap();
        assert!(skills.list().unwrap().is_empty());

        write(&user.join(SHARED), "tdd", "body");
        skills.link_shared(&user).unwrap();
        skills.link_shared(&user).unwrap();
        assert_eq!(skills.load("tdd").unwrap().unwrap().text, "body");

        fs::remove_file(&own).unwrap();
        write(&own, "mine", "body");
        skills.link_shared(&user).unwrap();
        assert!(skills.load("tdd").unwrap().is_none());
        assert_eq!(skills.list().unwrap().len(), 1);
    }

    #[test]
    fn a_skill_cannot_name_a_file_outside_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = paths::data_dir(tmp.path()).join("skills");
        write(&dir, "good", "---\ndescription: d\n---\nbody");
        fs::write(dir.join("good/more.md"), "x").unwrap();
        write(&dir, "large", &"x".repeat(70 << 10));
        fs::write(paths::data_dir(tmp.path()).join("key"), "secret").unwrap();
        fs::create_dir_all(dir.join("bad")).unwrap();
        symlink("../../key", dir.join("bad").join(FILE)).unwrap();
        fs::create_dir_all(dir.join("empty")).unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();
        // How other tools share one skill.
        symlink("good", dir.join("linked")).unwrap();

        let skills = Skills::at(tmp.path());
        let rows = skills.list().unwrap();
        let rows: Vec<_> = rows.iter().map(|s| (s.name.as_ref(), &*s.about)).collect();
        assert_eq!(
            rows,
            [
                ("bad", "(its SKILL.md is a link to another place)"),
                ("good", "d"),
                ("large", "(its SKILL.md is larger than 64 KiB)"),
                ("linked", "d"),
            ]
        );
        for name in ["../key", "", ".", "good/more.md", "empty", "notes.txt"] {
            assert_eq!(skills.load(name).unwrap(), None, "{name}");
        }
        let text = skills.load("good").unwrap().unwrap().text;
        let real = dir.join("good").canonicalize().unwrap();
        let want = format!(
            "body\n\nThe other files of this skill are in {}",
            real.display()
        );
        assert_eq!(text, want);
    }
}
