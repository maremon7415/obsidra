//! Rules of one's own for tidying a folder: files that fit the words of a search go into a folder.

use crate::entry::Entry;
use crate::search::{How, Query};
use crate::t;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    /// As in the search field: `type:image size:>5mb`.
    pub when: String,
    /// The name of the folder, beside the files.
    pub into: String,
}

/// For each file the first rule it fits. A rule without words fits nothing.
pub fn fits<T: std::ops::Deref<Target = Entry>>(rules: &[Rule], files: &[T]) -> Result<Vec<Option<usize>>> {
    let queries = rules
        .iter()
        .map(|rule| {
            let query = Query::parse(&rule.when, false, How::default())?;
            // Reading inside files is not done here, and leaving it out would move more than was asked for.
            if !query.content.is_empty() {
                bail!(t!("Rules can't look inside files yet."));
            }
            Ok(query)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(files.iter().map(|e| queries.iter().position(|q| !q.is_empty() && q.name_fits(&e.display_name().to_lowercase(), e.is_dir()) && q.stat_fits(e))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_rule_that_fits() {
        let t = tempfile::tempdir().unwrap();
        for (name, bytes) in [("Shot 1.png", 10), ("cat.jpg", 3000), ("bill.pdf", 10), ("notes", 10)] {
            std::fs::write(t.path().join(name), vec![b'x'; bytes]).unwrap();
        }
        let mut files = crate::list::list_dir(t.path()).unwrap();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let files: Vec<_> = files.into_iter().map(std::sync::Arc::new).collect();
        let rule = |when: &str, into: &str| Rule { when: when.into(), into: into.into() };
        let rules = [rule("shot type:image", "Screenshots"), rule("type:image size:>1kb", "Pictures"), rule("", "All"), rule("ext:pdf size:", "Papers")];
        // By name: "Shot 1.png", "bill.pdf", "cat.jpg", "notes".
        assert_eq!(fits(&rules, &files).unwrap(), [Some(0), Some(3), Some(1), None]);
        assert!(fits(&[rule("content:x", "y")], &files).is_err());
        assert!(fits(&[rule("size:big", "y")], &files).is_err());
    }
}
