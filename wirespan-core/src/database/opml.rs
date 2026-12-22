// Copyright (c) 2002-2025 Brent Simmons, Ranchero Software
// Copyright (c) 2026 Brandon LaRocque
// Licensed under the MIT License. See LICENSE in the project root for details.

use serde::{Deserialize, Serialize};

use crate::error::{ParseError, Result};
use crate::models::{Feed, Folder};
use crate::text::escape_bare_ampersands;

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct OpmlDocument {
    #[serde(rename = "@version", default)]
    pub version: String,
    #[serde(default)]
    pub head: Head,
    pub body: Body,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Head {
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Body {
    #[serde(rename = "outline", default)]
    pub outlines: Vec<Outline>,
}

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Outline {
    #[serde(rename = "@text", skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(rename = "@title", skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(rename = "@xmlUrl", skip_serializing_if = "Option::is_none")]
    pub xml_url: Option<String>,
    #[serde(rename = "@htmlUrl", skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
    /// Server-assigned folder external ID (matching NNW `Folder.swift`'s
    /// `nnw_externalID` attribute). Internal to `local.opml`; never emitted
    /// by user-facing `serialize_account_opml`.
    #[serde(
        rename = "@nnw_externalID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub external_id: Option<String>,
    /// Non-URL feed ID (e.g., Miniflux integer feed ID or Inoreader stream ID)
    /// persisted in `local.opml` so startup cleanup and timeline queries see
    /// the real `feed_id` before the first sync completes. Internal only.
    #[serde(
        rename = "@wirespan_feedID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub feed_id: Option<String>,
    /// User-edited display name override persisted in `local.opml`.
    #[serde(
        rename = "@wirespan_editedName",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub edited_name: Option<String>,
    #[serde(rename = "outline", default)]
    pub outlines: Vec<Outline>,
}

#[derive(Clone)]
pub struct OpmlFile {
    pub folders: Vec<Folder>,
    pub standalone_feeds: Vec<Feed>,
}

/// Read a subscription list Wirespan saved itself (`local.opml` and its
/// siblings).
pub fn parse_opml(xml: &str) -> Result<OpmlFile> {
    let mut folders = Vec::new();
    let mut standalone_feeds = Vec::new();

    for outline in parse_outlines(xml)? {
        if is_feed(&outline) {
            standalone_feeds.extend(parse_feed(&outline));
        } else {
            let mut feeds = Vec::new();
            flatten_feeds(&outline.outlines, &mut feeds);
            folders.push(Folder {
                name: outline
                    .title
                    .or(outline.text)
                    .unwrap_or_else(|| "Unnamed Folder".to_string()),
                external_id: outline.external_id.filter(|s| !s.is_empty()),
                feeds,
            });
        }
    }

    Ok(OpmlFile {
        folders,
        standalone_feeds,
    })
}

/// Read an OPML file the user picked, from any app and in any encoding.
/// Port of NNW `OPMLNormalizer.normalize`:
///
/// 1. Feeds are deduped by `xmlUrl` within their parent.
/// 2. A folder with no name (`titleFromAttributes`: neither `title` nor
///    `text`) is a transparent wrapper: its children move one level up.
/// 3. Folders never nest more than one level deep. A named folder takes
///    in the feeds of every folder inside it.
///
/// The ids a server gave feeds and folders ([`Outline::feed_id`],
/// [`Outline::external_id`]) are left behind. They only mean something in
/// the account that saved them: a list copied from a Miniflux account gave
/// local feeds ids like `42`, which another feed could already have.
pub fn parse_imported_opml(data: &[u8]) -> Result<OpmlFile> {
    let xml = crate::parser::encoding::xml_to_utf8(data);
    let outlines = parse_outlines(&xml)?;
    let mut file = OpmlFile {
        folders: Vec::new(),
        standalone_feeds: Vec::new(),
    };
    add_imported(&outlines, &mut file);
    dedup_by_url(&mut file.standalone_feeds);
    Ok(file)
}

fn add_imported(outlines: &[Outline], file: &mut OpmlFile) {
    for outline in outlines {
        if is_feed(outline) {
            file.standalone_feeds.extend(imported_feed(outline));
            continue;
        }
        match outline.title.as_ref().or(outline.text.as_ref()) {
            None => add_imported(&outline.outlines, file),
            Some(name) => {
                let mut feeds = Vec::new();
                flatten_feeds(&outline.outlines, &mut feeds);
                for feed in &mut feeds {
                    feed.id = feed.url.clone();
                }
                dedup_by_url(&mut feeds);
                file.folders.push(Folder {
                    name: name.clone(),
                    external_id: None,
                    feeds,
                });
            }
        }
    }
}

fn imported_feed(outline: &Outline) -> Option<Feed> {
    let mut feed = parse_feed(outline)?;
    feed.id = feed.url.clone();
    Some(feed)
}

fn dedup_by_url(feeds: &mut Vec<Feed>) {
    let mut seen = std::collections::HashSet::new();
    feeds.retain(|feed| seen.insert(feed.url.clone()));
}

/// How deep a subscription list may nest. Deeper than any real one, and
/// shallow enough for the deserializer, which recurses: a file of 100,000
/// nested outlines ran out of stack and took the app down.
const MAX_DEPTH: usize = 128;

fn parse_outlines(xml: &str) -> Result<Vec<Outline>> {
    use quick_xml::events::Event;

    // Lists that other programs wrote have it in `xmlUrl="…?a=1&b=2"`.
    let xml = &*escape_bare_ampersands(xml);
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut depth = 0usize;
    loop {
        match reader.read_event().map_err(ParseError::Xml)? {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof => break,
            _ => {}
        }
        if depth > MAX_DEPTH {
            return Err(ParseError::Malformed("folders nested too deeply".into()).into());
        }
    }
    let doc: OpmlDocument =
        quick_xml::de::from_str(xml).map_err(|e| ParseError::XmlDe(e.to_string()))?;
    Ok(doc.body.outlines)
}

/// Merge a normalized incoming `OpmlFile` into `existing`, returning the new
/// state plus the list of feeds that were actually added (for refresh).
///
/// Rules (port of NNW `Account.addOPMLItems` behavior):
/// 1. Dedup feeds by `xmlUrl` against the union of every existing feed
///    (top-level + every folder's contents). NNW: `existingFeed(withURL:)`.
/// 2. New top-level feeds append to `standalone_feeds`.
/// 3. Folders match by name (case-sensitive). If a folder of that name
///    exists, merge feeds into it; if not, create it. NNW: `ensureFolder(with:)`.
/// 4. Never overwrite `edited_name` — NNW preserves user renames by writing
///    a feed's `editedName` independently of OPML. We don't carry that
///    in OPML at all, so the dedup-by-url skip is sufficient.
pub fn merge_opml(existing: &OpmlFile, incoming: OpmlFile) -> (OpmlFile, Vec<Feed>) {
    use std::collections::HashSet;

    let mut merged = OpmlFile {
        folders: existing.folders.clone(),
        standalone_feeds: existing.standalone_feeds.clone(),
    };
    let mut added: Vec<Feed> = Vec::new();

    let mut known_urls: HashSet<String> = HashSet::new();
    for f in &merged.standalone_feeds {
        known_urls.insert(f.url.clone());
    }
    for folder in &merged.folders {
        for f in &folder.feeds {
            known_urls.insert(f.url.clone());
        }
    }

    for feed in incoming.standalone_feeds {
        if !known_urls.contains(&feed.url) {
            known_urls.insert(feed.url.clone());
            added.push(feed.clone());
            merged.standalone_feeds.push(feed);
        }
    }

    for folder in incoming.folders {
        let target_idx = match merged.folders.iter().position(|f| f.name == folder.name) {
            Some(idx) => idx,
            None => {
                merged.folders.push(Folder {
                    name: folder.name.clone(),
                    external_id: folder.external_id.clone(),
                    feeds: Vec::new(),
                });
                merged.folders.len() - 1
            }
        };
        for feed in folder.feeds {
            if !known_urls.contains(&feed.url) {
                known_urls.insert(feed.url.clone());
                added.push(feed.clone());
                merged.folders[target_idx].feeds.push(feed);
            }
        }
    }

    (merged, added)
}

/// Reconcile the OPML tree against a Miniflux server's categories and
/// feeds. Port of the Miniflux delegate's `syncFolders` / `syncFeeds` /
/// `syncFeedFolderRelationship` (upstream matches by external id, not
/// name, so renaming a category keeps its folder). The server is
/// authoritative: folders = categories, each feed lives in its
/// category's folder, a feed no longer on the server is dropped, and
/// the server owns feed titles (an edited_name cannot outlive the
/// server's rename — the user-facing rename path renames server-side
/// first). A category-less feed (a lenient decode on older servers)
/// keeps its current placement.
pub fn sync_miniflux_account(
    existing: &OpmlFile,
    categories: &[crate::network::miniflux::MinifluxCategory],
    feeds: &[crate::network::miniflux::MinifluxFeed],
) -> OpmlFile {
    // The server's feed set, keyed by integer id, in server order.
    let mut built: std::collections::HashMap<i64, Feed> = std::collections::HashMap::new();
    let mut existing_by_id: std::collections::HashMap<&str, &Feed> =
        std::collections::HashMap::new();
    let mut existing_by_url: std::collections::HashMap<&str, &Feed> =
        std::collections::HashMap::new();
    for feed in existing
        .standalone_feeds
        .iter()
        .chain(existing.folders.iter().flat_map(|f| f.feeds.iter()))
    {
        existing_by_id.insert(feed.id.as_str(), feed);
        existing_by_url.insert(feed.url.as_str(), feed);
    }
    for feed in feeds {
        let id_string = feed.feed_id.to_string();
        let prior = existing_by_id
            .get(id_string.as_str())
            .or_else(|| existing_by_url.get(feed.feed_url.as_str()))
            .copied();
        let name = feed
            .title
            .clone()
            .filter(|t| !t.is_empty())
            .or_else(|| prior.and_then(|f| f.name.clone()));
        built.insert(
            feed.feed_id,
            Feed {
                id: id_string,
                url: feed.feed_url.clone(),
                name,
                edited_name: None,
                home_page_url: feed.site_url.clone(),
            },
        );
    }
    let server_ids: std::collections::HashSet<i64> = feeds.iter().map(|f| f.feed_id).collect();
    // A feed whose category decode was lenient (absent): its placement
    // is unchanged (upstream `feedIDsWithNoCategory`).
    let uncategorized_ids: std::collections::HashSet<i64> = feeds
        .iter()
        .filter(|f| f.category.is_none())
        .map(|f| f.feed_id)
        .collect();

    // Server-known folders (categories), in server order, matched by
    // external id so a renamed category keeps its local folder.
    let mut folders: Vec<Folder> = Vec::new();
    for category in categories {
        let external_id = category.category_id.to_string();
        let prior = existing
            .folders
            .iter()
            .find(|f| f.external_id.as_deref() == Some(external_id.as_str()));
        let prior_feeds = prior.map(|f| f.feeds.clone()).unwrap_or_default();

        let mut next: Vec<Feed> = Vec::new();
        for feed in feeds
            .iter()
            .filter(|f| f.category.as_ref().map(|c| c.category_id) == Some(category.category_id))
        {
            if let Some(built_feed) = built.remove(&feed.feed_id) {
                next.push(built_feed);
            }
        }
        // Uncategorized feeds that previously lived here keep their
        // placement (upstream `feedIDsWithNoCategory`).
        for prior_feed in prior_feeds {
            // Server id when the feed carries one (post-first-sync);
            // a pre-reconcile local feed matches by URL instead.
            let id = prior_feed.id.parse::<i64>().ok().or_else(|| {
                feeds
                    .iter()
                    .find(|f| f.feed_url == prior_feed.url)
                    .map(|f| f.feed_id)
            });
            let Some(id) = id else {
                continue;
            };
            if uncategorized_ids.contains(&id)
                && !next.iter().any(|f| f.id == id.to_string())
                && let Some(built_feed) = built.remove(&id)
            {
                next.push(built_feed);
            }
        }
        folders.push(Folder {
            name: category.title.clone(),
            external_id: Some(external_id),
            feeds: next,
        });
    }

    // Local-only folders (created here; no server category yet): keep
    // them and their still-subscribed feeds, replaced with the built
    // versions so renames propagate. Unlike the Inoreader reconcile,
    // an empty local-only folder can never be adopted server-side by
    // tagging — Miniflux categories are created explicitly (the
    // create-folder path stamps the external id) — so it stays as-is.
    for folder in &existing.folders {
        if folder.external_id.is_some() {
            continue;
        }
        if folders.iter().any(|f| f.name == folder.name) {
            continue;
        }
        let kept: Vec<Feed> = folder
            .feeds
            .iter()
            .filter_map(|f| {
                f.id.parse::<i64>().ok().or_else(|| {
                    feeds
                        .iter()
                        .find(|sf| sf.feed_url == f.url)
                        .map(|sf| sf.feed_id)
                })
            })
            .filter(|id| server_ids.contains(id))
            .filter_map(|id| built.remove(&id))
            .collect();
        folders.push(Folder {
            name: folder.name.clone(),
            external_id: None,
            feeds: kept,
        });
    }

    // Whatever the folders didn't claim (uncategorized feeds with no
    // prior placement) goes top-level, in server order.
    let mut feed_order: Vec<i64> = feeds.iter().map(|f| f.feed_id).collect();
    feed_order.sort_unstable();
    let mut standalone_feeds: Vec<Feed> = Vec::new();
    for id in feed_order {
        if let Some(built_feed) = built.remove(&id) {
            standalone_feeds.push(built_feed);
        }
    }

    OpmlFile {
        folders,
        standalone_feeds,
    }
}

/// Rebuild the OPML tree from the Inoreader subscription + tag lists,
/// merged with the local tree (`existing`). The server is authoritative
/// for which feeds exist and how they are grouped, but four things must
/// survive the reconcile (ports of NNW `ReaderAPIAccountDelegate` fixes
/// from the 2026-07/09 window):
///
/// * an existing feed keeps its `edited_name`, and an empty server
///   title does not blank a name we already have (`9412559ad`);
/// * a subscription whose category names a folder the tag list doesn't
///   know lands at the top level instead of being dropped
///   (`8e0007233`, `2b46ee65c`);
/// * a just-created local folder survives the sync — the Reader API has
///   no create-tag endpoint, so the server only learns a folder when a
///   feed is tagged with it (`f50bcd4ff`). Feeds already inside such a
///   folder stay there while the server doesn't group them; once the
///   server groups them (or groups them elsewhere), the server wins.
pub fn sync_inoreader_account(
    existing: &OpmlFile,
    subscriptions: Vec<crate::network::inoreader::ReaderAPISubscription>,
    tags: Vec<crate::network::inoreader::ReaderAPITag>,
) -> OpmlFile {
    // Server-known folder names, from the tag list. `/state/` tags are
    // read/starred states, not folders.
    let server_folder_names: std::collections::HashSet<String> = tags
        .iter()
        .filter(|t| !t.id.contains("/state/"))
        .filter_map(|t| t.id.split('/').next_back().map(str::to_string))
        .collect();

    // Kept local-only folders, in existing order. A folder deleted on
    // the server while empty is indistinguishable from one that was
    // never synced, and keeping it is the cheaper wrong answer: the
    // user can delete it here, whereas a vanished new folder loses
    // work in progress.
    let mut folders: Vec<Folder> = Vec::new();
    for folder in &existing.folders {
        if !server_folder_names.contains(&folder.name) {
            folders.push(folder.clone());
        }
    }
    let local_only_folder_names: std::collections::HashSet<String> =
        folders.iter().map(|f| f.name.clone()).collect();

    // Server-known folders, in tag order. All of them, even if no feed
    // lands inside — the tag exists server-side.
    for tag in &tags {
        if tag.id.contains("/state/") {
            continue;
        }
        if let Some(name) = tag.id.split('/').next_back()
            && !folders.iter().any(|f| f.name == name)
        {
            folders.push(Folder {
                name: name.to_string(),
                external_id: None,
                feeds: Vec::new(),
            });
        }
    }

    // Existing feeds by id (fallback url), for name/edited_name carry-over.
    let mut existing_by_id: std::collections::HashMap<&str, &Feed> =
        std::collections::HashMap::new();
    let mut existing_by_url: std::collections::HashMap<&str, &Feed> =
        std::collections::HashMap::new();
    for feed in existing
        .standalone_feeds
        .iter()
        .chain(existing.folders.iter().flat_map(|f| f.feeds.iter()))
    {
        existing_by_id.insert(feed.id.as_str(), feed);
        existing_by_url.insert(feed.url.as_str(), feed);
    }

    let mut standalone_feeds: Vec<Feed> = Vec::new();
    let mut subscribed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for sub in subscriptions {
        let prior = existing_by_id
            .get(sub.feed_id.as_str())
            .or_else(|| existing_by_url.get(sub.url.as_str()))
            .copied();

        // NNW `9412559ad`: only overwrite the name when the server
        // provides a non-empty one, and never touch `edited_name`.
        let name = if sub.title.is_empty() {
            prior.and_then(|f| f.name.clone())
        } else {
            Some(sub.title.clone())
        };
        let feed = Feed {
            id: sub.feed_id.clone(),
            url: sub.url.clone(),
            name,
            edited_name: prior.and_then(|f| f.edited_name.clone()),
            home_page_url: sub.html_url.clone(),
        };
        subscribed_ids.insert(feed.id.clone());

        let category_names: Vec<&str> = sub
            .categories
            .iter()
            .filter_map(|c| c.id.split('/').next_back())
            .collect();

        if category_names.is_empty() {
            // Server doesn't group this feed. If it already lives in a
            // local-only folder (created here, tag not on the server
            // yet), keep it there — replacing the stale copy so a
            // renamed feed doesn't duplicate; otherwise top level.
            let target = folders.iter_mut().find(|f| {
                local_only_folder_names.contains(&f.name)
                    && f.feeds
                        .iter()
                        .any(|existing_feed| existing_feed.id == feed.id)
            });
            match target {
                Some(folder) => {
                    if let Some(slot) = folder.feeds.iter_mut().find(|f| f.id == feed.id) {
                        *slot = feed;
                    }
                }
                None => standalone_feeds.push(feed),
            }
            continue;
        }

        // Server grouping wins. A category naming an unknown folder
        // (tag list missed it) must not drop the feed — top level
        // instead (`8e0007233`).
        let mut placed = false;
        let mut seen_folders = std::collections::HashSet::new();
        for category_name in &category_names {
            if server_folder_names.contains(*category_name)
                && let Some(folder) = folders.iter_mut().find(|f| f.name == *category_name)
                && seen_folders.insert(folder.name.clone())
            {
                folder.feeds.push(feed.clone());
                placed = true;
            }
        }
        // The server grouped this feed, so any stale copy in a kept
        // local-only folder loses — it must not end up in two places.
        for folder in folders.iter_mut() {
            if local_only_folder_names.contains(&folder.name) {
                folder.feeds.retain(|f| f.id != feed.id);
            }
        }
        if !placed {
            standalone_feeds.push(feed);
        }
    }

    // A feed in a kept local-only folder that is no longer in the
    // subscription list was unsubscribed — drop it there too.
    for folder in folders.iter_mut() {
        if local_only_folder_names.contains(&folder.name) {
            folder.feeds.retain(|f| subscribed_ids.contains(&f.id));
        }
    }

    OpmlFile {
        folders,
        standalone_feeds,
    }
}

/// Hand-rolled OPML writer matching NNW's `OPMLExporter.OPMLString` byte
/// shape. The on-disk save path uses the serde-driven `serialize_opml`
/// because round-trippable structure is what matters there; user-facing
/// exports use this so the file looks identical to NetNewsWire's output
/// (same attribute order, same `description=""` placeholder, same
/// `version="RSS"`, tab indentation).
pub fn serialize_account_opml(title: &str, file: &OpmlFile) -> String {
    let escaped_title = escape_xml(title);
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<!-- OPML generated by wirespan -->\n");
    s.push_str("<opml version=\"1.1\">\n");
    s.push_str("\t<head>\n");
    s.push_str(&format!("\t\t<title>{}</title>\n", escaped_title));
    s.push_str("\t</head>\n");
    s.push_str("<body>\n");

    // NNW `Account.OPMLString`: top-level feeds first (sorted), then folders
    // (sorted). Sorting keeps export output stable across runs.
    let mut feeds_sorted: Vec<&Feed> = file.standalone_feeds.iter().collect();
    feeds_sorted.sort_by_key(|f| feed_sort_key(f));
    for feed in feeds_sorted {
        s.push_str(&feed_opml_string(feed, 1));
    }

    let mut folders_sorted: Vec<&Folder> = file.folders.iter().collect();
    folders_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for folder in folders_sorted {
        s.push_str(&folder_opml_string(folder, 1));
    }

    s.push_str("</body>\n");
    s.push_str("</opml>");
    s
}

fn feed_opml_string(feed: &Feed, indent: usize) -> String {
    // NNW Feed.OPMLString uses editedName ?? name ?? "" — never `nameForDisplay`,
    // because that can stamp "Untitled" onto disk.
    let name = feed
        .edited_name
        .as_deref()
        .or(feed.name.as_deref())
        .unwrap_or("");
    let escaped_name = escape_xml(name);
    let escaped_html = feed
        .home_page_url
        .as_deref()
        .map(escape_xml)
        .unwrap_or_default();
    let escaped_xml = escape_xml(&feed.url);

    format!(
        "{indent}<outline text=\"{name}\" title=\"{name}\" description=\"\" type=\"rss\" version=\"RSS\" htmlUrl=\"{html}\" xmlUrl=\"{xml}\"/>\n",
        indent = "\t".repeat(indent),
        name = escaped_name,
        html = escaped_html,
        xml = escaped_xml,
    )
}

fn folder_opml_string(folder: &Folder, indent: usize) -> String {
    let escaped_name = escape_xml(&folder.name);
    let pad = "\t".repeat(indent);

    if folder.feeds.is_empty() {
        // NNW Folder.OPMLString self-closes when no children exist.
        return format!(
            "{pad}<outline text=\"{name}\" title=\"{name}\"/>\n",
            pad = pad,
            name = escaped_name,
        );
    }

    let mut s = format!(
        "{pad}<outline text=\"{name}\" title=\"{name}\">\n",
        pad = pad,
        name = escaped_name,
    );
    let mut feeds_sorted: Vec<&Feed> = folder.feeds.iter().collect();
    feeds_sorted.sort_by_key(|f| feed_sort_key(f));
    for feed in feeds_sorted {
        s.push_str(&feed_opml_string(feed, indent + 1));
    }
    s.push_str(&pad);
    s.push_str("</outline>\n");
    s
}

fn feed_sort_key(feed: &Feed) -> String {
    feed.edited_name
        .clone()
        .or_else(|| feed.name.clone())
        .unwrap_or_else(|| feed.url.clone())
        .to_lowercase()
}

/// Characters illegal in XML 1.0: most control codes (tab, LF, CR are
/// the legal ones) and the non-characters around the surrogate block.
/// A Rust `char` is always a scalar, so surrogates can't occur here.
/// quick-xml escapes the five predefined entities but writes these raw,
/// and one raw control character in local.opml makes the whole file
/// fail to parse on the next load. Port of NNW `858b65931`
/// (escapingSpecialXMLCharacters dropping illegal scalars).
fn is_legal_xml_character(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r')
        || ('\u{20}'..='\u{D7FF}').contains(&c)
        || ('\u{E000}'..='\u{FFFD}').contains(&c)
        || (c as u32 >= 0x10000)
}

/// `escape_xml` with the illegal-character drop.
fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => {
                if is_legal_xml_character(c) {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Illegal-character filter for the serde-driven save path, where
/// quick-xml does the entity escaping itself.
fn xml_safe(s: &str) -> String {
    s.chars().filter(|c| is_legal_xml_character(*c)).collect()
}

fn is_feed(outline: &Outline) -> bool {
    // Older wirespan builds (and the serde default behavior) sometimes wrote
    // `xmlUrl=""` on folder outlines. Treat empty strings as "no URL" so
    // folders aren't misclassified as zero-URL feeds.
    let has_xml = outline
        .xml_url
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    has_xml || outline.type_.as_deref() == Some("rss")
}

fn parse_feed(outline: &Outline) -> Option<Feed> {
    let url = outline.xml_url.clone().filter(|s| !s.is_empty())?;
    let id = outline
        .feed_id
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| url.clone());
    Some(Feed {
        id,
        url,
        name: outline.title.clone().or_else(|| outline.text.clone()),
        edited_name: outline.edited_name.clone().filter(|s| !s.is_empty()),
        home_page_url: outline.html_url.clone().filter(|s| !s.is_empty()),
    })
}

fn flatten_feeds(outlines: &[Outline], feeds: &mut Vec<Feed>) {
    for outline in outlines {
        if is_feed(outline) {
            if let Some(feed) = parse_feed(outline) {
                feeds.push(feed);
            }
        } else {
            flatten_feeds(&outline.outlines, feeds);
        }
    }
}

/// The subscription list as Wirespan saves it, ids included.
pub fn serialize_opml(opml_file: &OpmlFile) -> Result<String> {
    let folders = opml_file.folders.iter().map(folder_outline);
    let feeds = opml_file.standalone_feeds.iter().map(feed_outline);
    let doc = OpmlDocument {
        version: "1.0".to_string(),
        head: Head {
            title: Some("wirespan".to_string()),
        },
        body: Body {
            outlines: folders.chain(feeds).collect(),
        },
    };

    let mut buf = String::new();
    let mut ser = quick_xml::se::Serializer::new(&mut buf);
    ser.indent(' ', 4);
    doc.serialize(ser)
        .map_err(|e| ParseError::XmlSe(e.to_string()))?;

    Ok(buf)
}

fn feed_outline(feed: &Feed) -> Outline {
    let name = feed.name.as_deref().map(xml_safe);
    Outline {
        text: name.clone(),
        title: name,
        type_: Some("rss".to_string()),
        xml_url: Some(xml_safe(&feed.url)),
        html_url: feed.home_page_url.as_deref().map(xml_safe),
        external_id: None,
        feed_id: (feed.id != feed.url).then(|| xml_safe(&feed.id)),
        edited_name: feed.edited_name.as_deref().map(xml_safe),
        outlines: Vec::new(),
    }
}

fn folder_outline(folder: &Folder) -> Outline {
    Outline {
        text: Some(xml_safe(&folder.name)),
        title: Some(xml_safe(&folder.name)),
        external_id: folder.external_id.as_deref().map(xml_safe),
        outlines: folder.feeds.iter().map(feed_outline).collect(),
        ..Outline::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(url: &str, name: &str) -> Feed {
        Feed {
            id: url.to_string(),
            url: url.to_string(),
            name: Some(name.to_string()),
            edited_name: None,
            home_page_url: None,
        }
    }

    fn import(body: &str) -> OpmlFile {
        let xml = format!("<opml version=\"1.0\"><head/><body>{body}</body></opml>");
        parse_imported_opml(xml.as_bytes()).expect("valid OPML")
    }

    fn urls(feeds: &[Feed]) -> Vec<&str> {
        feeds.iter().map(|f| f.url.as_str()).collect()
    }

    #[test]
    fn a_bare_ampersand_or_a_missing_head_does_not_fail_the_import() {
        let opml = br#"<opml version="1.0"><body>
            <outline text="R&D" xmlUrl="https://example.com/feed?a=1&b=2&amp;c=3"/>
        </body></opml>"#;
        let file = parse_imported_opml(opml).unwrap();
        assert_eq!(
            file.standalone_feeds[0].url,
            "https://example.com/feed?a=1&b=2&c=3"
        );
        assert_eq!(file.standalone_feeds[0].name.as_deref(), Some("R&D"));
    }

    #[test]
    fn import_drops_a_nameless_wrapper() {
        // NNW's `titleFromAttributes == nil` branch in OPMLNormalizer.
        let file = import(
            r#"<outline>
                 <outline title="A" type="rss" xmlUrl="https://a/feed"/>
                 <outline title="B" type="rss" xmlUrl="https://b/feed"/>
               </outline>"#,
        );
        assert!(file.folders.is_empty());
        assert_eq!(
            urls(&file.standalone_feeds),
            ["https://a/feed", "https://b/feed"]
        );
    }

    #[test]
    fn import_flattens_nested_folders_and_dedups() {
        let file = import(
            r#"<outline text="Tech">
                 <outline title="X" type="rss" xmlUrl="https://x/feed"/>
                 <outline title="Subgroup">
                   <outline title="Y" type="rss" xmlUrl="https://y/feed"/>
                   <outline title="X again" type="rss" xmlUrl="https://x/feed"/>
                 </outline>
               </outline>"#,
        );
        assert_eq!(file.folders.len(), 1);
        assert_eq!(file.folders[0].name, "Tech");
        assert_eq!(
            urls(&file.folders[0].feeds),
            ["https://x/feed", "https://y/feed"]
        );
        assert!(file.standalone_feeds.is_empty());
    }

    #[test]
    fn import_leaves_another_accounts_ids_behind() {
        let file = import(
            r#"<outline title="News" nnw_externalID="7">
                 <outline title="X" type="rss" xmlUrl="https://x/feed" wirespan_feedID="42"/>
               </outline>
               <outline title="Y" type="rss" xmlUrl="https://y/feed" wirespan_feedID="43"/>"#,
        );
        assert_eq!(file.folders[0].external_id, None);
        assert_eq!(file.folders[0].feeds[0].id, "https://x/feed");
        assert_eq!(file.standalone_feeds[0].id, "https://y/feed");
    }

    #[test]
    fn import_reads_other_encodings() {
        let xml = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><opml version=\"1.0\"><head/>\
                   <body><outline title=\"Caf\u{e9}\" type=\"rss\" xmlUrl=\"https://x/\"/></body></opml>";
        let latin1: Vec<u8> = xml.chars().map(|c| c as u8).collect();
        let file = parse_imported_opml(&latin1).expect("valid OPML");
        assert_eq!(file.standalone_feeds[0].name.as_deref(), Some("Caf\u{e9}"));
    }

    #[test]
    fn a_very_deeply_nested_list_is_refused() {
        let depth = 100_000;
        let xml = format!(
            "<opml version=\"1.0\"><head/><body>{}{}</body></opml>",
            "<outline title=\"a\">".repeat(depth),
            "</outline>".repeat(depth)
        );
        assert!(parse_imported_opml(xml.as_bytes()).is_err());
    }

    #[test]
    fn merge_appends_only_new_feeds() {
        let existing = OpmlFile {
            folders: vec![Folder {
                name: "News".into(),
                external_id: None,
                feeds: vec![feed("https://a", "A")],
            }],
            standalone_feeds: vec![feed("https://x", "X")],
        };
        let incoming = OpmlFile {
            folders: vec![Folder {
                name: "News".into(),
                external_id: None,
                feeds: vec![feed("https://a", "A-renamed"), feed("https://b", "B")],
            }],
            standalone_feeds: vec![feed("https://x", "X-renamed"), feed("https://y", "Y")],
        };
        let (merged, added) = merge_opml(&existing, incoming);

        // Top-level: x preserved (with original name "X"), y added.
        assert_eq!(merged.standalone_feeds.len(), 2);
        assert_eq!(merged.standalone_feeds[0].name.as_deref(), Some("X"));
        assert_eq!(merged.standalone_feeds[1].url, "https://y");

        // Folder "News" gets b appended; a is preserved with original name.
        assert_eq!(merged.folders.len(), 1);
        assert_eq!(merged.folders[0].feeds.len(), 2);
        assert_eq!(merged.folders[0].feeds[0].name.as_deref(), Some("A"));
        assert_eq!(merged.folders[0].feeds[1].url, "https://b");

        // `added` reports only the genuinely new feeds.
        let added_urls: Vec<&str> = added.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(added_urls, vec!["https://y", "https://b"]);
    }

    #[test]
    fn merge_creates_missing_folder() {
        let existing = OpmlFile {
            folders: Vec::new(),
            standalone_feeds: Vec::new(),
        };
        let incoming = OpmlFile {
            folders: vec![Folder {
                name: "New".into(),
                external_id: None,
                feeds: vec![feed("https://a", "A")],
            }],
            standalone_feeds: Vec::new(),
        };
        let (merged, added) = merge_opml(&existing, incoming);
        assert_eq!(merged.folders.len(), 1);
        assert_eq!(merged.folders[0].name, "New");
        assert_eq!(added.len(), 1);
    }

    #[test]
    fn export_matches_nnw_shape() {
        let file = OpmlFile {
            folders: vec![Folder {
                name: "Tech & News".into(),
                external_id: None,
                feeds: vec![Feed {
                    id: "https://a".into(),
                    url: "https://a".into(),
                    name: Some("A".into()),
                    edited_name: None,
                    home_page_url: Some("https://a.example".into()),
                }],
            }],
            standalone_feeds: vec![Feed {
                id: "https://b".into(),
                url: "https://b".into(),
                name: Some("B".into()),
                edited_name: Some("Bee".into()),
                home_page_url: None,
            }],
        };
        let s = serialize_account_opml("export.opml", &file);
        // Shape checks: header, comment, NNW attribute order, edited_name wins,
        // ampersand escaped in folder title, version="RSS", description="".
        assert!(s.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(s.contains("<!-- OPML generated by wirespan -->"));
        assert!(s.contains("<title>export.opml</title>"));
        assert!(s.contains("Tech &amp; News"));
        assert!(s.contains(
            "<outline text=\"Bee\" title=\"Bee\" description=\"\" type=\"rss\" version=\"RSS\" htmlUrl=\"\" xmlUrl=\"https://b\"/>"
        ));
        assert!(s.ends_with("</opml>"));
    }

    #[test]
    fn escape_xml_and_serialize_drop_illegal_xml_characters() {
        // NNW `858b65931`: control characters other than tab/LF/CR are
        // illegal in XML 1.0. Written raw they poison local.opml — the
        // next load fails to parse and the subscription list is lost.
        let dirty = "a\u{0}b\u{1F}c\td\ne\rf\u{7}g";
        assert_eq!(escape_xml(dirty), "abc\td\ne\rfg");
        // Sanity: entity escaping is unchanged.
        assert_eq!(escape_xml("a&b<c>"), "a&amp;b&lt;c&gt;");

        // The serde save path (what actually writes local.opml) filters
        // too: quick-xml escapes entities but passes control chars raw.
        let file = OpmlFile {
            folders: vec![Folder {
                name: "f\u{2}lder".into(),
                external_id: None,
                feeds: vec![Feed {
                    id: "https://x".into(),
                    url: "https://x\u{3}/feed".into(),
                    name: Some("n\u{4}me".into()),
                    edited_name: None,
                    home_page_url: None,
                }],
            }],
            standalone_feeds: vec![],
        };
        let xml = serialize_opml(&file).unwrap();
        assert!(!xml.contains('\u{2}') && !xml.contains('\u{3}') && !xml.contains('\u{4}'));
        // The file must round-trip through our own parser instead of
        // failing the next load.
        let reparsed = parse_opml(&xml).expect("poisoned OPML");
        assert_eq!(reparsed.folders[0].name, "flder");
        assert_eq!(reparsed.folders[0].feeds[0].name.as_deref(), Some("nme"));
    }

    // --- sync_inoreader_account ---

    fn sub(
        id: &str,
        title: &str,
        categories: &[&str],
    ) -> crate::network::inoreader::ReaderAPISubscription {
        crate::network::inoreader::ReaderAPISubscription {
            feed_id: id.to_string(),
            title: title.to_string(),
            categories: categories
                .iter()
                .map(|c| crate::network::inoreader::ReaderAPITag {
                    id: format!("user/-/label/{c}"),
                    sortid: None,
                })
                .collect(),
            url: format!("https://{id}/feed"),
            html_url: Some(format!("https://{id}")),
            icon_url: None,
        }
    }

    fn server_tag(name: &str) -> crate::network::inoreader::ReaderAPITag {
        crate::network::inoreader::ReaderAPITag {
            id: format!("user/1234/label/{name}"),
            sortid: None,
        }
    }

    #[test]
    fn sync_preserves_edited_name_and_skips_empty_title() {
        // NNW `9412559ad`: the reconcile must not wipe edited_name, and
        // an empty server title must not blank a name we already have.
        let existing = OpmlFile {
            folders: vec![],
            standalone_feeds: vec![Feed {
                id: "feed/1".into(),
                url: "https://one/feed".into(),
                name: Some("Old Name".into()),
                edited_name: Some("My Name".into()),
                home_page_url: None,
            }],
        };
        let subs = vec![sub("feed/1", "", &[])];
        let out = sync_inoreader_account(&existing, subs, vec![]);
        assert_eq!(out.standalone_feeds.len(), 1);
        assert_eq!(out.standalone_feeds[0].name.as_deref(), Some("Old Name"));
        assert_eq!(
            out.standalone_feeds[0].edited_name.as_deref(),
            Some("My Name")
        );

        // Non-empty server title replaces `name`, edited_name still holds.
        let subs = vec![sub("feed/1", "Server Name", &[])];
        let out = sync_inoreader_account(&existing, subs, vec![]);
        assert_eq!(out.standalone_feeds[0].name.as_deref(), Some("Server Name"));
        assert_eq!(
            out.standalone_feeds[0].edited_name.as_deref(),
            Some("My Name")
        );
    }

    #[test]
    fn sync_feed_with_unknown_folder_goes_top_level_not_dropped() {
        // NNW `8e0007233` / `2b46ee65c`: a subscription categorized into
        // a folder the tag list doesn't know must survive the reconcile.
        let existing = OpmlFile {
            folders: vec![],
            standalone_feeds: vec![],
        };
        let subs = vec![sub("feed/1", "One", &["Ghost Folder"])];
        let out = sync_inoreader_account(&existing, subs, vec![server_tag("Other")]);
        assert!(out.standalone_feeds.iter().any(|f| f.id == "feed/1"));
        assert!(out.folders.iter().all(|f| f.name != "Ghost Folder"));
    }

    #[test]
    fn sync_keeps_local_only_folder_and_its_feed() {
        // NNW `f50bcd4ff`: a folder created locally has no tag on the
        // server until a feed is tagged with it, so the sync must not
        // drop it — and a feed already inside stays there while the
        // server doesn't group it.
        let existing = OpmlFile {
            folders: vec![Folder {
                name: "New Folder".into(),
                external_id: None,
                feeds: vec![Feed {
                    id: "feed/1".into(),
                    url: "https://one/feed".into(),
                    name: Some("One".into()),
                    edited_name: None,
                    home_page_url: None,
                }],
            }],
            standalone_feeds: vec![],
        };
        let subs = vec![sub("feed/1", "One", &[])];
        let out = sync_inoreader_account(&existing, subs, vec![]);
        assert_eq!(out.folders.len(), 1);
        assert_eq!(out.folders[0].name, "New Folder");
        assert_eq!(out.folders[0].feeds.len(), 1);
        assert_eq!(out.folders[0].feeds[0].id, "feed/1");
        assert!(out.standalone_feeds.is_empty());

        // Once the server groups the feed elsewhere, the server wins:
        // the feed moves and the (now empty) local folder stays.
        let subs = vec![sub("feed/1", "One", &["Server Folder"])];
        let out = sync_inoreader_account(&existing, subs, vec![server_tag("Server Folder")]);
        assert!(
            out.folders
                .iter()
                .any(|f| f.name == "Server Folder" && f.feeds.iter().any(|f| f.id == "feed/1"))
        );
        let local = out.folders.iter().find(|f| f.name == "New Folder").unwrap();
        assert!(local.feeds.is_empty());
    }

    #[test]
    fn sync_drops_unsubscribed_feed_from_local_folder() {
        let existing = OpmlFile {
            folders: vec![Folder {
                name: "Local".into(),
                external_id: None,
                feeds: vec![Feed {
                    id: "feed/1".into(),
                    url: "https://one/feed".into(),
                    name: Some("One".into()),
                    edited_name: None,
                    home_page_url: None,
                }],
            }],
            standalone_feeds: vec![],
        };
        let subs = vec![sub("feed/2", "Two", &[])];
        let out = sync_inoreader_account(&existing, subs, vec![]);
        let local = out.folders.iter().find(|f| f.name == "Local").unwrap();
        assert!(local.feeds.is_empty());
        assert_eq!(out.standalone_feeds.len(), 1);
    }

    #[test]
    fn sync_miniflux_renames_folder_by_external_id_and_moves_feeds() {
        use crate::network::miniflux::{MinifluxCategory, MinifluxFeed};
        let existing = OpmlFile {
            standalone_feeds: Vec::new(),
            folders: vec![Folder {
                name: "Tech".into(),
                external_id: Some("7".into()),
                feeds: vec![feed("https://a.example/rss", "A")],
            }],
        };
        // The category renamed server-side ("Tech" -> "Development");
        // the feed moved into category 9.
        let categories = vec![
            MinifluxCategory {
                category_id: 7,
                title: "Development".into(),
            },
            MinifluxCategory {
                category_id: 9,
                title: "News".into(),
            },
        ];
        let mk = |id: i64, url: &str, cat: i64| MinifluxFeed {
            feed_id: id,
            feed_url: url.to_string(),
            site_url: None,
            title: Some(format!("Feed {id}")),
            category: Some(MinifluxCategory {
                category_id: cat,
                title: String::new(),
            }),
        };
        let feeds = vec![
            mk(310, "https://a.example/rss", 9),
            mk(311, "https://b.example/rss", 7),
        ];
        let out = sync_miniflux_account(&existing, &categories, &feeds);
        // The folder matched by external id 7 carries the rename.
        let dev = out
            .folders
            .iter()
            .find(|f| f.external_id.as_deref() == Some("7"))
            .unwrap();
        assert_eq!(dev.name, "Development");
        assert_eq!(dev.feeds.len(), 1);
        assert_eq!(dev.feeds[0].id, "311");
        let news = out
            .folders
            .iter()
            .find(|f| f.external_id.as_deref() == Some("9"))
            .unwrap();
        assert_eq!(news.feeds.len(), 1);
        assert_eq!(news.feeds[0].id, "310");
        assert!(out.standalone_feeds.is_empty());
    }

    #[test]
    fn sync_miniflux_drops_unsubscribed_and_keeps_uncategorized_placement() {
        use crate::network::miniflux::{MinifluxCategory, MinifluxFeed};
        let existing = OpmlFile {
            standalone_feeds: Vec::new(),
            folders: vec![Folder {
                name: "All".into(),
                external_id: Some("1".into()),
                feeds: vec![
                    feed("https://a.example/rss", "A"),
                    feed("https://gone.example/rss", "G"),
                ],
            }],
        };
        let categories = vec![MinifluxCategory {
            category_id: 1,
            title: "All".into(),
        }];
        // Feed A present but its category decode was lenient (absent);
        // feed G is gone from the server.
        let feeds = vec![MinifluxFeed {
            feed_id: 310,
            feed_url: "https://a.example/rss".into(),
            site_url: None,
            title: Some("A".into()),
            category: None,
        }];
        let out = sync_miniflux_account(&existing, &categories, &feeds);
        assert_eq!(out.folders.len(), 1);
        // A keeps its placement; G is dropped.
        assert_eq!(out.folders[0].feeds.len(), 1);
        assert_eq!(out.folders[0].feeds[0].id, "310");
    }

    #[test]
    fn sync_miniflux_keeps_a_local_only_folder_and_its_subscribed_feeds() {
        use crate::network::miniflux::{MinifluxCategory, MinifluxFeed};
        let existing = OpmlFile {
            standalone_feeds: Vec::new(),
            folders: vec![Folder {
                name: "Local drafts".into(),
                external_id: None,
                feeds: vec![feed("https://a.example/rss", "A")],
            }],
        };
        let categories = vec![MinifluxCategory {
            category_id: 1,
            title: "All".into(),
        }];
        let feeds = vec![MinifluxFeed {
            feed_id: 310,
            feed_url: "https://a.example/rss".into(),
            site_url: None,
            title: Some("A".into()),
            category: Some(MinifluxCategory {
                category_id: 1,
                title: String::new(),
            }),
        }];
        let out = sync_miniflux_account(&existing, &categories, &feeds);
        assert_eq!(out.folders.len(), 2);
        let local = out
            .folders
            .iter()
            .find(|f| f.name == "Local drafts")
            .unwrap();
        assert_eq!(local.external_id, None);
        // The feed's server home is category 1, so the local-only
        // folder loses it (a feed has one category; the server wins).
        assert_eq!(local.feeds.len(), 0);
        assert_eq!(
            out.folders
                .iter()
                .find(|f| f.external_id.as_deref() == Some("1"))
                .unwrap()
                .feeds
                .len(),
            1
        );
    }
}
