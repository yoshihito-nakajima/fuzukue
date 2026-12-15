use super::*;
use fuzukue_server_protocol::LiteratureReviewTodo;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub(super) struct Node {
    pub id: String,
    pub title: String,
    pub kind: KindLabel,
    pub entry: Option<usize>,
    pub path: Option<String>,
    pub route: Option<String>,
    pub review: Option<Reason>,
    #[serde(default)]
    pub impacted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum KindLabel {
    Writing,
    Method,
    Section,
    Point,
    Claim,
    Record,
    Source,
    Ambiguous,
    Fingerprint,
}

impl KindLabel {
    pub fn key(self) -> &'static str {
        match self {
            Self::Writing => "literature-evidence-writing",
            Self::Method => "literature-evidence-method",
            Self::Section => "literature-evidence-section",
            Self::Point => "literature-evidence-point",
            Self::Claim => "literature-claims",
            Self::Record => "literature-records",
            Self::Source => "literature-sources",
            Self::Ambiguous => "literature-evidence-ambiguous",
            Self::Fingerprint => "literature-evidence-fingerprint",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Reason {
    Unread,
    Stale,
    Findings,
    Pass,
}

impl Reason {
    pub fn key(self) -> &'static str {
        match self {
            Self::Unread => review_key(None),
            Self::Stale => review_key(Some(Review::Stale)),
            Self::Findings => review_key(Some(Review::Findings)),
            Self::Pass => review_key(Some(Review::Pass)),
        }
    }

    pub fn candidate(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Unread => Some(("unread", self.key())),
            Self::Stale => Some(("stale", "literature-evidence-research")),
            Self::Findings => Some(("findings", self.key())),
            Self::Pass => None,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Links {
    pub links: Vec<Link>,
    pub incoming: Vec<Link>,
}

#[derive(Deserialize)]
pub(super) struct Link {
    pub id: String,
    pub status: Status,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Current,
    Changed,
    Unanchored,
    Unknown,
    Unsupported,
    Missing,
    Ambiguous,
}

impl Status {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Current => "literature-evidence-current",
            Self::Changed => "literature-evidence-changed",
            Self::Unanchored => "literature-evidence-unanchored",
            Self::Unknown => "literature-evidence-unknown",
            Self::Unsupported => "literature-evidence-unsupported",
            Self::Missing => "literature-evidence-missing",
            Self::Ambiguous => "literature-evidence-ambiguous",
        }
    }
}

pub(super) fn validate(index: &Manifest) -> Result<()> {
    ensure!(
        index.evidence.len() <= ENTRY_LIMIT,
        "Too many evidence nodes"
    );
    ensure!(
        index
            .evidence
            .windows(2)
            .all(|pair| pair[0].id < pair[1].id),
        "Unordered evidence index"
    );
    let mut entries = HashSet::new();
    for node in &index.evidence {
        ensure!(
            node.id.split_once(':').is_some() && valid_id(&node.id) && node.title.len() <= 512,
            "Invalid evidence node"
        );
        if let Some(ordinal) = node.entry {
            let kind = match node.kind {
                KindLabel::Claim => Kind::Claim,
                KindLabel::Record => Kind::Record,
                KindLabel::Source => Kind::Source,
                _ => anyhow::bail!("Invalid evidence entry kind"),
            };
            ensure!(
                entries.insert(ordinal)
                    && index
                        .entries
                        .get(ordinal)
                        .is_some_and(|entry| entry.kind == kind
                            && node
                                .id
                                .split_once(':')
                                .is_some_and(|(_, id)| id == entry.id)),
                "Invalid evidence entry"
            );
        }
    }
    Ok(())
}

impl Location {
    pub(super) fn evidence(&self, generation: &str, index: usize) -> DocumentLocator {
        self.at(&format!(
            "{}.literature-{generation}/evidence-{index}.json",
            self.project
        ))
    }

    pub(super) fn imported(&self, path: &str, kind: KindLabel) -> Option<DocumentLocator> {
        if !relative(path) || !path.ends_with(".md") {
            return None;
        }
        let (root, path_in_root) = path.split_once('/')?;
        if root == self.project {
            return None;
        }
        let parts: Vec<_> = path_in_root.split('/').collect();
        let supported = match (kind, parts.as_slice()) {
            (KindLabel::Writing, ["cards", _, _]) => true,
            (KindLabel::Method, ["src", _] | ["route", _, "card" | "map" | "finding", _]) => true,
            (KindLabel::Method, ["pool", _, ..]) => true,
            _ => false,
        };
        supported.then(|| self.at(path))
    }
}

pub(super) fn candidate(
    file: &DocumentFile,
    node: &Node,
    reason: &str,
    text: String,
) -> LiteratureReviewTodo {
    let mut digest = Sha256::new();
    for part in [
        file.locator.toryo_id.as_str(),
        file.locator.root_id.as_str(),
        file.locator.relative_path.as_str(),
        node.id.as_str(),
        reason,
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    LiteratureReviewTodo {
        key: format!("{:x}", digest.finalize()),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literature_imported_locations_stay_in_the_workspace_and_card_layout() {
        let location = Location::new(&DocumentLocator {
            toryo_id: "local".into(),
            root_id: "workspace".into(),
            relative_path: "research/Lantern.fuzukue-literature.json".into(),
        })
        .unwrap();
        let card = location
            .imported("Manuscript/cards/book/chapter.md", KindLabel::Writing)
            .unwrap();
        assert_eq!(card.root_id, "workspace");
        assert_eq!(
            card.relative_path,
            "research/Manuscript/cards/book/chapter.md"
        );
        for path in [
            "../Manuscript/cards/book/chapter.md",
            "Manuscript/cards/../chapter.md",
            "/Manuscript/cards/book/chapter.md",
            "Manuscript/cards/book/chapter.html",
            "Lantern/cards/book/chapter.md",
            "Manuscript/src/chapter.md",
        ] {
            assert!(
                location.imported(path, KindLabel::Writing).is_none(),
                "{path}"
            );
        }
        assert!(location
            .imported("Method/route/test/finding/f.md", KindLabel::Method)
            .is_some());
        assert!(location
            .imported("Method/route/test/output/f.md", KindLabel::Method)
            .is_none());
    }

    #[test]
    fn literature_review_keys_are_stable_across_labels_and_scoped_to_the_index_and_reason() {
        let node: Node =
            serde_json::from_str(r#"{"id":"lit:reader","title":"Reader","kind":"claim"}"#).unwrap();
        let mut file = DocumentFile {
            id: "index".into(),
            locator: DocumentLocator {
                toryo_id: "local".into(),
                root_id: "root".into(),
                relative_path: "Lantern.fuzukue-literature.json".into(),
            },
        };
        let key = candidate(&file, &node, "stale", "Review".into()).key;
        assert_eq!(key, candidate(&file, &node, "stale", "再調査".into()).key);
        assert_ne!(
            key,
            candidate(&file, &node, "findings", "Review".into()).key
        );
        file.locator.relative_path = "Other.fuzukue-literature.json".into();
        assert_ne!(key, candidate(&file, &node, "stale", "Review".into()).key);
    }
}
