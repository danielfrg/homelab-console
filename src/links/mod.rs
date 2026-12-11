//! The launchpad's links: one per HTTPRoute, named and grouped by the route's annotations.

mod catalog;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use catalog::{Catalog, Loading, Snapshot, Source};

/// Route annotations use the `homelab-console/` prefix; the original `homelab-launcher/`
/// prefix is still read so existing routes keep working.
const ANNOTATION_PREFIX: &str = "homelab-console/";
const LEGACY_ANNOTATION_PREFIX: &str = "homelab-launcher/";

/// Only the presentation fields the launchpad needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Namespace and HTTPRoute name.
    pub id: String,
    pub name: String,
    pub url: String,
    /// Additional internal hostnames.
    #[serde(deserialize_with = "list_or_nothing")]
    pub aliases: Vec<String>,
    pub description: String,
    pub group: String,
    /// Optional icon identifier.
    pub icon: String,
}

/// A list that may be written as `null`.
fn list_or_nothing<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

/// The links of a list of HTTPRoute objects, by name. Routes that are hidden or have no usable
/// hostname are left out.
pub fn from_routes(routes: &[Value]) -> Vec<Link> {
    let mut links = Vec::with_capacity(routes.len());
    for route in routes {
        let annotations = string_map(&route["metadata"]["annotations"]);
        let annotation = |key: &str| {
            annotations
                .iter()
                .find(|(name, _)| *name == format!("{ANNOTATION_PREFIX}{key}"))
                .or_else(|| {
                    annotations
                        .iter()
                        .find(|(name, _)| *name == format!("{LEGACY_ANNOTATION_PREFIX}{key}"))
                })
                .map_or("", |(_, value)| value.as_str())
        };
        if annotation("enabled").trim().eq_ignore_ascii_case("false") {
            continue;
        }
        // A list with anything but text in it is not a list of hostnames.
        let hosts = match &route["spec"]["hostnames"] {
            Value::Array(hosts) => match hosts.iter().map(Value::as_str).collect::<Option<Vec<_>>>() {
                Some(hosts) => hosts,
                None => continue,
            },
            Value::Null => Vec::new(),
            _ => continue,
        };
        let mut seen = HashSet::new();
        let hostnames: Vec<&str> = hosts
            .into_iter()
            .filter(|host| is_dns_subdomain(host) && seen.insert(*host))
            .collect();
        let Some(first) = hostnames.first() else {
            continue;
        };

        let route_name = route["metadata"]["name"].as_str().unwrap_or_default();
        let namespace = route["metadata"]["namespace"].as_str().unwrap_or_default();
        let mut name = annotation("name").trim().to_owned();
        if name.is_empty() {
            name = humanize(route_name.strip_suffix("-http").unwrap_or(route_name));
        }
        let mut group = annotation("group").trim().to_owned();
        if group.is_empty() {
            "Apps".clone_into(&mut group);
        }
        links.push(Link {
            id: format!("{namespace}/{route_name}"),
            name,
            url: format!("https://{first}"),
            aliases: hostnames[1..].iter().map(|host| (*host).to_owned()).collect(),
            description: annotation("description").to_owned(),
            group,
            icon: annotation("icon").to_owned(),
        });
    }
    links.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    links
}

/// The entries of a JSON object whose values are all text; anything else is no map at all.
pub(crate) fn string_map(value: &Value) -> Vec<(String, String)> {
    let Value::Object(map) = value else {
        return Vec::new();
    };
    map.iter()
        .map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// A DNS-1123 subdomain: lowercase labels of letters, digits and inner dashes, joined by dots.
fn is_dns_subdomain(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            let bytes = label.as_bytes();
            let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();

            bytes.first().is_some_and(edge)
                && bytes.last().is_some_and(edge)
                && bytes.iter().all(|byte| edge(byte) || *byte == b'-')
        })
}

/// `file-browser` as `File Browser`.
fn humanize(name: &str) -> String {
    name.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            let first = letters.next().map(simple_uppercase).unwrap_or_default();
            format!("{first}{}", letters.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One letter in upper case, when that is still one letter.
fn simple_uppercase(letter: char) -> char {
    let mut upper = letter.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(upper), None) => upper,
        _ => letter,
    }
}
