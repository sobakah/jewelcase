//! What a pull does, worked out before anything is written (CONCEPT.md
//! §6.5). Jewelcase Mobile's `nas/PullPlan.kt` has the same rules but one:
//! Android has no trash to move a file to that isn't the pull's own unchanged
//! copy, so there it's left out of the plan and asked about.

use std::collections::{HashMap, HashSet};

/// A file in the NAS's music folder; paths relative to it, `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    /// Where it is, or goes, in the music folder here: the NAS's path,
    /// unless the filesystem here can't store that (`names.rs`).
    pub path: String,
    /// Where the NAS has it.
    pub nas_path: String,
    pub size: u64,
    /// Unix ms.
    pub modified: i64,
}

impl RemoteFile {
    /// A file with the same path here as on the NAS.
    pub fn new(path: impl Into<String>, size: u64, modified: i64) -> Self {
        let path = path.into();
        Self {
            nas_path: path.clone(),
            path,
            size,
            modified,
        }
    }
}

/// A file in the music folder here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalFile {
    pub size: u64,
    /// Unix ms.
    pub modified: i64,
    /// When the file or its attributes last changed (ctime), Unix ns: unlike
    /// `modified`, no program can set it back.
    pub changed: i64,
}

/// What the pull wrote: the NAS's size and date of the file then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pulled {
    pub size: u64,
    pub modified: i64,
    /// The copy's [`LocalFile::changed`] once it was in place (`None`: in
    /// older records, and for a part).
    pub changed: Option<i64>,
}

impl Pulled {
    /// The same version of the NAS's file. By the second: WebDAV gives no
    /// more, a mounted share does, and the pull changes between the two.
    pub fn same_version(&self, other: &Self) -> bool {
        self.size == other.size && seconds(self.modified) == seconds(other.modified)
    }
}

fn seconds(ms: i64) -> i64 {
    ms.div_euclid(1000)
}

impl From<&RemoteFile> for Pulled {
    fn from(file: &RemoteFile) -> Self {
        Self {
            size: file.size,
            modified: file.modified,
            changed: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullPlan {
    /// New on the NAS, changed there since the last pull, or missing here.
    pub download: Vec<RemoteFile>,
    /// Here already but not from a pull (copied by hand), with the NAS's
    /// size and no older than the NAS's file: counted as pulled, not
    /// downloaded again.
    pub adopt: Vec<RemoteFile>,
    /// Pulled once, gone from the NAS since, still here: removed only when
    /// asked.
    pub gone: Vec<String>,
    /// Pulled once, gone from the NAS and from here: only the record goes.
    pub forget: Vec<String>,
    /// Pulled and unchanged on the NAS since, whatever was done to the copy
    /// here.
    pub up_to_date: usize,
    /// Unfinished downloads whose folder couldn't be read this time: kept.
    pub keep_parts: Vec<String>,
}

/// `path` is `folder` or something in it (the empty one: the music folder).
pub(crate) fn is_below(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl PullPlan {
    /// `unknown`: whether nothing is known of the NAS's file for a path here,
    /// as its folder couldn't be read or is left out. What was pulled from there isn't gone.
    pub fn of(
        remote: &[RemoteFile],
        local: &HashMap<String, LocalFile>,
        pulled: &HashMap<String, Pulled>,
        unknown: impl Fn(&str) -> bool,
    ) -> Self {
        let mut plan = Self::default();
        for file in remote {
            let here = local.get(&file.path);
            let record = pulled.get(&file.path);
            match (here, record) {
                // The NAS's file is the one pulled: the copy here stays, also
                // when it was changed here since (lyrics embedded, tags
                // edited). It's replaced, after going to the trash, only once
                // the NAS's file changes.
                (Some(_), Some(record)) if record.same_version(&Pulled::from(file)) => {
                    plan.up_to_date += 1;
                }
                (Some(here), None)
                    if here.size == file.size
                        && seconds(here.modified) >= seconds(file.modified) =>
                {
                    plan.adopt.push(file.clone());
                }
                _ => plan.download.push(file.clone()),
            }
        }
        let on_nas: HashSet<&str> = remote.iter().map(|f| f.path.as_str()).collect();
        let mut missing: Vec<&String> = pulled
            .keys()
            .filter(|p| !on_nas.contains(p.as_str()))
            .filter(|p| !unknown(p))
            .collect();
        missing.sort();
        for path in missing {
            if local.contains_key(path) {
                plan.gone.push(path.clone());
            } else {
                plan.forget.push(path.clone());
            }
        }
        plan
    }

    /// Bytes to download.
    pub fn bytes(&self) -> u64 {
        self.download.iter().map(|f| f.size).sum()
    }

    /// Something to download or to count as pulled.
    pub fn has_work(&self) -> bool {
        !self.download.is_empty() || !self.adopt.is_empty()
    }

    pub fn nothing_to_do(&self) -> bool {
        !self.has_work() && self.forget.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(path: &str, size: u64, modified: i64) -> RemoteFile {
        RemoteFile::new(path, size, modified)
    }

    fn local(size: u64, modified: i64) -> LocalFile {
        LocalFile {
            size,
            modified,
            changed: 0,
        }
    }

    fn copy(size: u64, modified: i64) -> Pulled {
        Pulled {
            size,
            modified,
            changed: None,
        }
    }

    #[test]
    fn new_changed_and_missing_files_are_downloaded() {
        let nas = [
            remote("new.flac", 10, 100),
            remote("changed.flac", 20, 2_000),
            remote("lost.flac", 5, 50),
        ];
        let here = HashMap::from([("changed.flac".to_owned(), local(20, 1_500))]);
        let pulled = HashMap::from([
            ("changed.flac".to_owned(), copy(20, 1_500)),
            ("lost.flac".to_owned(), copy(5, 50)),
        ]);
        let plan = PullPlan::of(&nas, &here, &pulled, |_| false);
        let names: Vec<_> = plan.download.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["new.flac", "changed.flac", "lost.flac"]);
        assert_eq!(plan.bytes(), 35);
        assert_eq!(plan.up_to_date, 0);
    }

    #[test]
    fn pulled_files_with_the_same_size_and_date_are_up_to_date() {
        let nas = [remote("a.flac", 10, 100)];
        let here = HashMap::from([("a.flac".to_owned(), local(10, 999))]);
        let pulled = HashMap::from([("a.flac".to_owned(), copy(10, 100))]);
        let plan = PullPlan::of(&nas, &here, &pulled, |_| false);
        assert_eq!(plan.up_to_date, 1);
        assert!(plan.nothing_to_do());
    }

    /// The mounted share gives dates to the millisecond, WebDAV to the second.
    #[test]
    fn the_same_file_over_webdav_and_from_the_share_is_one_version() {
        let (share, webdav) = (1_796_292_000_123, 1_796_292_000_000);
        for (pulled_as, listed_as) in [(share, webdav), (webdav, share)] {
            let pulled = HashMap::from([("a.flac".to_owned(), copy(10, pulled_as))]);
            // Lyrics embedded here since.
            let here = HashMap::from([("a.flac".to_owned(), local(14, pulled_as + 5_000))]);
            let nas = [remote("a.flac", 10, listed_as)];
            let plan = PullPlan::of(&nas, &here, &pulled, |_| false);
            assert_eq!((plan.up_to_date, plan.download.len()), (1, 0));
            // Copied by hand: not older either.
            let here = HashMap::from([("a.flac".to_owned(), local(10, pulled_as))]);
            let plan = PullPlan::of(&nas, &here, &HashMap::new(), |_| false);
            assert_eq!((plan.adopt.len(), plan.download.len()), (1, 0));
        }
    }

    /// A desktop's files change in place (lyrembed, a tag editor): a pulled
    /// copy changed here stays while the NAS's file is the one pulled.
    #[test]
    fn a_pulled_copy_changed_here_stays_until_the_nas_file_changes() {
        let pulled = HashMap::from([("a.flac".to_owned(), copy(10, 100))]);
        let here = HashMap::from([("a.flac".to_owned(), local(14, 500))]);
        let plan = PullPlan::of(&[remote("a.flac", 10, 100)], &here, &pulled, |_| false);
        assert_eq!(plan.up_to_date, 1);
        assert!(plan.download.is_empty());
        let plan = PullPlan::of(&[remote("a.flac", 12, 200)], &here, &pulled, |_| false);
        assert_eq!(plan.download, [remote("a.flac", 12, 200)]);
    }

    #[test]
    fn a_copy_made_by_hand_is_adopted_when_its_size_matches_and_it_is_not_older() {
        let nas = [
            remote("same.flac", 10, 2_000),
            remote("older.flac", 10, 2_000),
            remote("other.flac", 10, 2_000),
        ];
        let here = HashMap::from([
            ("same.flac".to_owned(), local(10, 2_000)),
            ("older.flac".to_owned(), local(10, 1_999)),
            ("other.flac".to_owned(), local(11, 200)),
        ]);
        let plan = PullPlan::of(&nas, &here, &HashMap::new(), |_| false);
        assert_eq!(plan.adopt, [remote("same.flac", 10, 2_000)]);
        let names: Vec<_> = plan.download.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["older.flac", "other.flac"]);
    }

    #[test]
    fn only_pulled_files_gone_from_the_nas_are_offered_for_removal() {
        let nas = [remote("kept.flac", 1, 1)];
        let here = HashMap::from([
            ("kept.flac".to_owned(), local(1, 1)),
            ("gone.flac".to_owned(), local(1, 1)),
            ("mine.flac".to_owned(), local(1, 1)),
        ]);
        let pulled = HashMap::from([
            ("kept.flac".to_owned(), copy(1, 1)),
            ("gone.flac".to_owned(), copy(1, 1)),
            ("forgotten.flac".to_owned(), copy(1, 1)),
        ]);
        let plan = PullPlan::of(&nas, &here, &pulled, |_| false);
        // mine.flac was never pulled: never offered.
        assert_eq!(plan.gone, ["gone.flac"]);
        assert_eq!(plan.forget, ["forgotten.flac"]);
        assert!(!plan.nothing_to_do());
    }

    #[test]
    fn what_couldnt_be_read_on_the_nas_isnt_gone() {
        let copy = copy(1, 1);
        let paths = ["A/1.flac", "AB/2.flac", "A/B/3.flac", "4.flac"];
        let pulled: HashMap<_, _> = paths.iter().map(|p| (p.to_string(), copy)).collect();
        let here: HashMap<_, _> = paths[..3]
            .iter()
            .map(|p| (p.to_string(), local(1, 1)))
            .collect();
        let gone = |unread: &[&str]| {
            let plan = PullPlan::of(&[], &here, &pulled, |path| {
                unread.iter().any(|folder| is_below(path, folder))
            });
            (plan.gone, plan.forget)
        };
        let owned = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert_eq!(gone(&["A"]), (owned(&["AB/2.flac"]), owned(&["4.flac"])));
        assert_eq!(
            gone(&["4.flac"]),
            (owned(&["A/1.flac", "A/B/3.flac", "AB/2.flac"]), vec![])
        );
        assert_eq!(gone(&[""]), (vec![], vec![]));
    }
}
