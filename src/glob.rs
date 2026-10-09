//! Shell filename expansion for unquoted `*`, `?` and `[...]` in command words.
//!
//! No match leaves the word as written, like bash without `nullglob`. Hidden
//! entries only match a segment that starts with an explicit `.`.

use std::fs;
use std::path::{Path, PathBuf};

pub fn has_glob_chars(text: &str) -> bool {
    text.chars().any(|ch| matches!(ch, '*' | '?' | '['))
}

/// Like [`has_glob_chars`] but ignores characters escaped with a backslash.
pub fn has_unescaped_glob_chars(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next();
            }
            '*' | '?' | '[' => return true,
            _ => {}
        }
    }
    false
}

/// Expands `pattern` relative to `cwd`. Returns the sorted matches, or the
/// pattern itself when nothing matches.
pub fn expand(pattern: &str, cwd: &Path) -> Vec<String> {
    let absolute = pattern.starts_with('/');
    let segments: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    if segments.is_empty() {
        return vec![pattern.to_string()];
    }
    let root = if absolute {
        PathBuf::from("/")
    } else {
        cwd.to_path_buf()
    };
    let mut found = Vec::new();
    walk(&root, String::new(), absolute, &segments, &mut found);
    if found.is_empty() {
        return vec![pattern.to_string()];
    }
    found.sort();
    found
}

fn walk(dir: &Path, shown: String, absolute: bool, segments: &[&str], found: &mut Vec<String>) {
    let Some((segment, rest)) = segments.split_first() else {
        found.push(shown);
        return;
    };
    let join = |name: &str| {
        if shown.is_empty() {
            if absolute {
                format!("/{name}")
            } else {
                name.to_string()
            }
        } else if shown == "/" {
            format!("/{name}")
        } else {
            format!("{shown}/{name}")
        }
    };
    if !has_unescaped_glob_chars(segment) {
        let name = unescape(segment);
        let next = dir.join(&name);
        if rest.is_empty() {
            if fs::symlink_metadata(&next).is_ok() {
                found.push(join(&name));
            }
        } else if next.is_dir() {
            walk(&next, join(&name), absolute, rest, found);
        }
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let pattern: Vec<char> = segment.chars().collect();
    for name in names {
        if name.starts_with('.') && !segment.starts_with('.') {
            continue;
        }
        let candidate: Vec<char> = name.chars().collect();
        if !matches(&pattern, &candidate) {
            continue;
        }
        let next = dir.join(&name);
        if rest.is_empty() {
            found.push(join(&name));
        } else if next.is_dir() {
            walk(&next, join(&name), absolute, rest, found);
        }
    }
}

fn unescape(segment: &str) -> String {
    let mut out = String::new();
    let mut chars = segment.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn matches(pattern: &[char], text: &[char]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return text.is_empty();
    };
    match first {
        '*' => (0..=text.len()).any(|skip| matches(rest, &text[skip..])),
        '?' => !text.is_empty() && matches(rest, &text[1..]),
        '\\' => match rest.split_first() {
            Some((escaped, rest)) => text.first() == Some(escaped) && matches(rest, &text[1..]),
            None => text.first() == Some(&'\\') && text.len() == 1,
        },
        '[' => match class(rest) {
            Some((negated, members, after)) => match text.first() {
                Some(ch) => {
                    let hit = members.iter().any(|(low, high)| low <= ch && ch <= high);
                    hit != negated && matches(after, &text[1..])
                }
                None => false,
            },
            // An unclosed `[` is an ordinary character.
            None => text.first() == Some(&'[') && matches(rest, &text[1..]),
        },
        other => text.first() == Some(other) && matches(rest, &text[1..]),
    }
}

type Members = Vec<(char, char)>;

/// Parses a bracket class body (after the `[`). Returns negation, ranges and
/// the pattern remaining after the closing `]`.
fn class(pattern: &[char]) -> Option<(bool, Members, &[char])> {
    let mut index = 0;
    let negated = matches!(pattern.first(), Some('!') | Some('^'));
    if negated {
        index += 1;
    }
    let mut members = Vec::new();
    let mut first = true;
    while index < pattern.len() {
        let ch = pattern[index];
        if ch == ']' && !first {
            return Some((negated, members, &pattern[index + 1..]));
        }
        first = false;
        if index + 2 < pattern.len() && pattern[index + 1] == '-' && pattern[index + 2] != ']' {
            members.push((ch, pattern[index + 2]));
            index += 3;
        } else {
            members.push((ch, ch));
            index += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> TempDir {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "spar-command-glob-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let dir = TempDir(root);
        for file in [
            "a.rs",
            "b.rs",
            "c.txt",
            ".hidden.rs",
            "src/x.rs",
            "src/y.txt",
        ] {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn star_matches_sorted_and_skips_hidden() {
        let dir = fixture();
        assert_eq!(expand("*.rs", dir.path()), ["a.rs", "b.rs"]);
        assert_eq!(expand(".*.rs", dir.path()), [".hidden.rs"]);
    }

    #[test]
    fn question_and_classes() {
        let dir = fixture();
        assert_eq!(expand("?.rs", dir.path()), ["a.rs", "b.rs"]);
        assert_eq!(expand("[ab].rs", dir.path()), ["a.rs", "b.rs"]);
        assert_eq!(expand("[!a].rs", dir.path()), ["b.rs"]);
        assert_eq!(expand("[a-c].*", dir.path()), ["a.rs", "b.rs", "c.txt"]);
    }

    #[test]
    fn directories_are_walked_per_segment() {
        let dir = fixture();
        assert_eq!(expand("src/*.rs", dir.path()), ["src/x.rs"]);
        assert_eq!(expand("*/y.txt", dir.path()), ["src/y.txt"]);
    }

    #[test]
    fn absolute_patterns_stay_absolute() {
        let dir = fixture();
        let pattern = format!("{}/*.txt", dir.path().display());
        assert_eq!(
            expand(&pattern, Path::new("/")),
            [format!("{}/c.txt", dir.path().display())]
        );
    }

    #[test]
    fn no_match_keeps_the_pattern() {
        let dir = fixture();
        assert_eq!(expand("*.zzz", dir.path()), ["*.zzz"]);
        assert_eq!(expand("nope/*.rs", dir.path()), ["nope/*.rs"]);
    }

    #[test]
    fn escaped_glob_chars_are_literal() {
        let dir = fixture();
        fs::write(dir.path().join("w*d"), "").unwrap();
        assert_eq!(expand("w\\*d", dir.path()), ["w*d"]);
        assert!(!has_unescaped_glob_chars("a\\*b"));
        assert!(has_unescaped_glob_chars("a*b"));
    }
}
