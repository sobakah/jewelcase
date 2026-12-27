//! The names the NAS's files get here. FAT and exFAT (memory cards, USB
//! sticks) refuse some characters and take "TWICE" and "Twice" for one
//! folder. Planned under the NAS's names, such files would fail, or be
//! missing here at every pull. The rule is Jewelcase Mobile's
//! (`nas/PhoneNames.kt`), so a card filled by either fits both.

use std::collections::{HashMap, HashSet};

use crate::plan::RemoteFile;

/// The longest name, in bytes: no filesystem takes more.
const MAX_NAME: usize = 255;
const MAX_EXTENSION: usize = 10;

/// `files` with the paths they have, or get, here ([`RemoteFile::nas_path`]
/// keeps the NAS's). A file pulled before keeps its name (`known`: path here
/// to path on the NAS); a folder or file `here` has in another spelling
/// keeps that one; of two files that would get one name, the second gets a
/// number.
pub fn local_names<'a>(
    files: Vec<RemoteFile>,
    here: impl Iterator<Item = &'a String>,
    known: &HashMap<String, String>,
) -> Vec<RemoteFile> {
    let mut spelt: HashMap<String, String> = HashMap::new();
    for path in here {
        for (end, _) in path.match_indices('/') {
            spelt
                .entry(key(&path[..end]))
                .or_insert_with(|| path[..end].to_owned());
        }
        spelt.entry(key(path)).or_insert_with(|| path.clone());
    }
    let known: HashMap<&str, &str> = known
        .iter()
        .map(|(here, nas)| (nas.as_str(), here.as_str()))
        .collect();
    // Names used before come first, then those that stay as they are: they
    // never get a number.
    let mut files = files;
    files.sort_by_cached_key(|file| {
        let changes = valid(name_of(&file.nas_path)) != name_of(&file.nas_path);
        let used = known.contains_key(file.nas_path.as_str());
        (!used, changes, file.nas_path.clone())
    });
    let mut folders: HashMap<String, String> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for file in &mut files {
        if let Some(path) = known.get(file.nas_path.as_str())
            && taken.insert(key(path))
        {
            file.path = (*path).to_owned();
            continue;
        }
        let (folder, name) = split(&file.nas_path);
        let folder = folder_here(folder, &mut folders, &mut spelt);
        let name = valid(name);
        let mut path = join(&folder, &name);
        let mut n = 2;
        while !taken.insert(key(&path)) {
            path = join(&folder, &numbered(&name, n));
            n += 1;
        }
        file.path = spelt.get(&key(&path)).cloned().unwrap_or(path);
    }
    files
}

/// The NAS's folder `path` as it's called here.
fn folder_here(
    path: &str,
    folders: &mut HashMap<String, String>,
    spelt: &mut HashMap<String, String>,
) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(known) = folders.get(path) {
        return known.clone();
    }
    let (above, name) = split(path);
    let here = join(&folder_here(above, folders, spelt), &valid(name));
    let here = spelt.entry(key(&here)).or_insert(here).clone();
    folders.insert(path.to_owned(), here.clone());
    here
}

fn key(path: &str) -> String {
    path.to_lowercase()
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn name_of(path: &str) -> &str {
    split(path).1
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// `name` as FAT takes it: "_" for each character it refuses, and for a dot
/// or space at the end, which it would drop.
fn valid(name: &str) -> String {
    let mut valid: String = name
        .chars()
        .map(|c| match c {
            '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|' | '\u{7f}' => '_',
            c if c < ' ' => '_',
            c => c,
        })
        .collect();
    if valid.ends_with(['.', ' ']) {
        valid.pop();
        valid.push('_');
    }
    valid
}

/// `name` with " (n)" before its extension, cut to fit.
fn numbered(name: &str, n: usize) -> String {
    let dot = name
        .rfind('.')
        .filter(|&dot| dot > 0 && name.len() - dot <= MAX_EXTENSION)
        .unwrap_or(name.len());
    let (stem, extension) = name.split_at(dot);
    let added = format!(" ({n})");
    let mut end = stem.len().min(MAX_NAME - added.len() - extension.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{added}{extension}", &stem[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(nas: &[&str], here: &[&str], known: &[(&str, &str)]) -> Vec<(String, String)> {
        let files = nas.iter().map(|p| RemoteFile::new(*p, 1, 1)).collect();
        let here: Vec<String> = here.iter().map(|p| p.to_string()).collect();
        let known = known
            .iter()
            .map(|(here, nas)| (here.to_string(), nas.to_string()))
            .collect();
        let mut names: Vec<_> = local_names(files, here.iter(), &known)
            .into_iter()
            .map(|f| (f.nas_path, f.path))
            .collect();
        names.sort();
        names
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn what_fat_refuses_becomes_an_underscore() {
        assert_eq!(
            names(
                &[
                    "A/Album: Live/Who?.flac",
                    "A/Ünï & co.flac",
                    "R.E.M./x.flac"
                ],
                &[],
                &[]
            ),
            pairs(&[
                ("A/Album: Live/Who?.flac", "A/Album_ Live/Who_.flac"),
                ("A/Ünï & co.flac", "A/Ünï & co.flac"),
                ("R.E.M./x.flac", "R.E.M_/x.flac"),
            ])
        );
    }

    #[test]
    fn folders_that_differ_only_in_case_are_one_and_the_spelling_here_stays() {
        assert_eq!(
            names(&["TWICE/a.flac", "Twice/b.flac"], &[], &[]),
            pairs(&[
                ("TWICE/a.flac", "TWICE/a.flac"),
                ("Twice/b.flac", "TWICE/b.flac")
            ])
        );
        assert_eq!(
            names(
                &["TWICE/a.flac", "TWICE/New/B.flac"],
                &["Twice/a.flac"],
                &[]
            ),
            pairs(&[
                ("TWICE/New/B.flac", "Twice/New/B.flac"),
                ("TWICE/a.flac", "Twice/a.flac")
            ])
        );
    }

    #[test]
    fn two_files_never_get_one_name() {
        assert_eq!(
            names(&["A/Who?.flac", "A/Who_.flac", "A/Who:.flac"], &[], &[]),
            pairs(&[
                ("A/Who:.flac", "A/Who_ (2).flac"),
                ("A/Who?.flac", "A/Who_ (3).flac"),
                ("A/Who_.flac", "A/Who_.flac"),
            ])
        );
        let long = format!("{}.flac", "春".repeat(83));
        assert!(numbered(&long, 12).len() <= MAX_NAME);
        assert!(numbered(&long, 12).ends_with("春 (12).flac"));
    }

    /// A file that comes to the NAS later doesn't take the name of one
    /// pulled before, which would then be downloaded again under another.
    #[test]
    fn a_file_pulled_before_keeps_its_name() {
        assert_eq!(
            names(
                &["A/Who:.flac", "A/Who?.flac", "A/Who_.flac"],
                &["A/Who_.flac"],
                &[("A/Who_.flac", "A/Who?.flac")]
            ),
            pairs(&[
                ("A/Who:.flac", "A/Who_ (3).flac"),
                ("A/Who?.flac", "A/Who_.flac"),
                ("A/Who_.flac", "A/Who_ (2).flac"),
            ])
        );
    }
}
