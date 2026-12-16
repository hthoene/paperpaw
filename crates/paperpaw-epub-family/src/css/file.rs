//! A small directory for large cached stylesheets. Each group covers
//! whole lines in source order. The key mask only skips impossible
//! matches. The same Rule still checks the tag and class on every hit.

use alloc::{string::String, vec::Vec};
use paperpaw_sdk::{Storage, StorageError, digest::fnv1a64, document::DocumentError};

use super::{Props, Rule, Rules};
use crate::{cached, fallible};

#[derive(Debug)]
pub(super) struct Sheet {
    path: String,
    groups: Vec<Group>,
}

#[derive(Debug, Default)]
struct Group {
    end: u32,
    keys: [u32; 8],
}

// A selector with a class must match that class. A bare tag must
// match the tag. Equal keys alone never establish a match.
fn key(name: &str) -> (usize, u32) {
    let n = fnv1a64(name.as_bytes()) as u8;
    (usize::from(n >> 5), 1 << (n & 31))
}

impl Rules {
    pub fn buffered(&self) -> usize {
        self.text.len()
    }

    /// The parser can keep reading into the same allocation once the
    /// encoded declarations are on the card. Font ids span all batches.
    pub fn flush(
        &mut self,
        storage: &dyn Storage,
        path: &str,
        written: &mut usize,
    ) -> Result<(), DocumentError> {
        if self.text.is_empty() {
            return Ok(());
        }
        *written += self.text.len();
        if *written > crate::package::MAX_STYLES {
            return Err(StorageError::TooLarge.into());
        }
        storage.append(path, self.text.as_bytes())?;
        self.rules.clear();
        self.text.clear();
        Ok(())
    }

    pub(crate) fn from_file(
        storage: &dyn Storage,
        path: String,
        size: u64,
    ) -> Result<Self, DocumentError> {
        let mut rules = Self::default();
        let mut groups = Vec::new();
        let mut group = Group::default();
        let mut first = 0;
        let mut result = Ok(());
        cached::lines_from(storage, &path, 0, |line, end| {
            result = (|| {
                if let Some((selector, value)) = line.split_once('\t') {
                    if selector == "@family" {
                        fallible::push(&mut rules.families, fallible::string(value)?)?;
                    } else {
                        let name = selector
                            .split_once('.')
                            .map_or(selector, |(_, class)| class);
                        let (i, bit) = key(name);
                        group.keys[i] |= bit;
                    }
                }
                group.end = end as u32;
                if end - first >= 2048 || end == size {
                    fallible::push(&mut groups, core::mem::take(&mut group))?;
                    first = end;
                }
                Ok::<_, DocumentError>(())
            })();
            result.is_ok()
        })?;
        result?;
        if first != size {
            return Err(StorageError::Io.into());
        }
        rules.sheet = Some(Sheet { path, groups });
        Ok(rules)
    }
}

impl Sheet {
    pub(super) fn lookup(
        &self,
        storage: &dyn Storage,
        tag: &str,
        classes: &str,
        levels: &mut [Props; 4],
    ) -> Result<(), DocumentError> {
        let mut start = 0;
        for group in &self.groups {
            let from = start;
            start = u64::from(group.end);
            let possible = |name| {
                let (i, bit) = key(name);
                group.keys[i] & bit != 0
            };
            if !possible(tag) && !classes.split_ascii_whitespace().any(possible) {
                continue;
            }
            let mut through = from;
            cached::lines_from(storage, &self.path, from, |line, end| {
                through = end;
                if let Some((selector, _)) = line.split_once('\t')
                    && let Some(rule) = Rule::new(0, selector)
                    && rule.matches(line, tag, classes)
                {
                    levels[usize::from(rule.specificity())].apply(&rule.props(line));
                }
                end < start
            })?;
            if through != start {
                return Err(StorageError::Io.into());
            }
        }
        Ok(())
    }
}
