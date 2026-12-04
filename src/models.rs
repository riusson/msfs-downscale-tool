use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::{fmt, marker::PhantomData};

use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Inventory and plan readers reject missing or unknown versions.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SchemaVersion {
    V1,
}

pub const SCHEMA_VERSION: SchemaVersion = SchemaVersion::V1;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Inventory {
    pub schema_version: SchemaVersion,
    /// Identifies the complete snapshot of the selected source packages.
    pub source_fingerprint: String,
    /// Keyed by package identifier.
    #[serde(deserialize_with = "read_unique_map")]
    pub packages: BTreeMap<String, PackageInventory>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackageInventory {
    pub package_version: String,
    /// The selected aircraft requires this package even if none of its textures change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required_dependency: bool,
    /// Keyed by slash-separated virtual path within this package.
    #[serde(deserialize_with = "read_unique_map")]
    pub textures: BTreeMap<String, Texture>,
    /// Manifest, layout and present files named by the layout. Older V1 inventories
    /// contain header summaries only.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "read_unique_map"
    )]
    pub files: BTreeMap<String, SourceFile>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub missing: BTreeSet<String>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SourceFile {
    pub kind: FileKind,
    pub size: u64,
    pub sha256: String,
    /// Exact layout spelling, if a companion `<texture>.json` is declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Manifest,
    Layout,
    Ktx2,
    Dds,
    Sidecar,
    Anchor,
    Other,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Texture {
    pub dimensions: Dimensions,
    pub mip_count: u32,
    /// Raw KTX2 vkFormat, including values the engine cannot process.
    pub vk_format: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Aggressive,
    Conservative,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Plan {
    pub schema_version: SchemaVersion,
    pub source_fingerprint: String,
    pub rule_revision: String,
    pub mode: Mode,
    pub max_dimension: u32,
    /// Same package identifiers and virtual paths as the source inventory.
    #[serde(deserialize_with = "read_plan_packages")]
    pub packages: BTreeMap<String, BTreeMap<String, Decision>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Decision {
    pub reason: String,
    pub action: TextureAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_estimate: Option<PayloadEstimate>,
}

impl Decision {
    pub fn display_reason(&self) -> std::borrow::Cow<'_, str> {
        // The serialized v3/v4 reason is part of existing packs' reviewed plan IDs.
        const OLD: &str = "resize with pinned Windows texconv";
        match self.reason.strip_prefix(OLD) {
            Some(rest) => format!("resize with pinned CPU converter{rest}").into(),
            None => (&self.reason).into(),
        }
    }
}

/// Compressed byte counts from validated input levels and planned BC block extents.
/// These are neither file sizes nor estimates or measurements of resident VRAM.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PayloadEstimate {
    /// All stored source levels.
    pub source_payload_bytes: u64,
    /// All planned output levels, including the complete source chain when kept.
    pub result_payload_bytes: u64,
    /// Zero for a kept texture; equals the result payload for a replacement.
    pub overlay_payload_bytes: u64,
    /// Only the selected source mip is exported to converter scratch space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resize_input_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum TextureAction {
    /// Leave the texture and its complete mip chain in the source package.
    Keep { dimensions: Dimensions },
    /// Copy the specified zero-based source level and all smaller levels.
    RetainMipTail {
        first_level: u32,
        target: Dimensions,
    },
    Resize {
        source_level: u32,
        target: Dimensions,
        mip_count: u32,
        /// Generate lower levels but copy the selected source mip as the output top.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retain_top: bool,
    },
    /// No build output is possible; the decision's reason explains why.
    Blocked,
    /// Excluded without blocking other texture replacements.
    Unsupported,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Progress {
    pub schema_version: SchemaVersion,
    pub completed_textures: u64,
    pub total_textures: u64,
}

impl TextureAction {
    pub fn writes_texture(&self) -> bool {
        matches!(self, Self::RetainMipTail { .. } | Self::Resize { .. })
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BuildReport {
    pub schema_version: SchemaVersion,
    pub source_fingerprint: String,
    pub written_textures: u64,
    /// On-disk texture bytes, excluding sidecars and package metadata.
    pub written_texture_bytes: u64,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "read_unique_map"
    )]
    pub resized_sha256: BTreeMap<String, String>,
    /// Converter observed during this build. Saved-pack verification cannot establish its identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converter: Option<String>,
    #[serde(default)]
    pub validation: Validation,
}

impl BuildReport {
    pub fn resize_summary(&self) -> Option<String> {
        if self.resized_sha256.is_empty() {
            return None;
        }
        let converter = self.converter.as_deref().unwrap_or("unknown");
        Some(format!(
            "Resized texture checksums match. Converter identity: {converter}."
        ))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationStatus {
    #[default]
    NotRun,
    Passed,
}

#[derive(Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Validation {
    pub structural: ValidationStatus,
    pub full_source_hashes: ValidationStatus,
    pub native_converter: ValidationStatus,
    pub simulator: ValidationStatus,
}

fn read_unique_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct UniqueMap<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for UniqueMap<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map with unique keys")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some(key) = input.next_key::<String>()? {
                match entries.entry(key) {
                    Entry::Vacant(entry) => {
                        entry.insert(input.next_value()?);
                    }
                    Entry::Occupied(entry) => {
                        return Err(A::Error::custom(format!("duplicate key {:?}", entry.key())));
                    }
                }
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(UniqueMap(PhantomData))
}

fn read_plan_packages<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, BTreeMap<String, Decision>>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Decisions(#[serde(deserialize_with = "read_unique_map")] BTreeMap<String, Decision>);

    let packages = read_unique_map(deserializer)?;
    Ok(packages
        .into_iter()
        .map(|(id, Decisions(paths))| (id, paths))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn inventory_round_trips_synthetic_package_metadata() {
        let document = json!({
            "schema_version": "V1",
            "source_fingerprint": "synthetic-snapshot",
            "packages": {"example": {
                "package_version": "1.0",
                "textures": {"textures/fabric.ktx2": {
                    "dimensions": {"width": 4096, "height": 1024},
                    "mip_count": 3, "vk_format": 142
                }}
            }}
        });
        let inventory: Inventory = serde_json::from_value(document.clone()).unwrap();
        assert_eq!(inventory.schema_version, SCHEMA_VERSION);
        assert_eq!(serde_json::to_value(inventory).unwrap(), document);
    }

    #[test]
    fn plan_round_trips_in_virtual_path_order() {
        let mut decisions = BTreeMap::new();
        decisions.insert(
            "textures/z.ktx2".into(),
            Decision {
                reason: "no mip fits".into(),
                action: TextureAction::Blocked,
                payload_estimate: None,
            },
        );
        decisions.insert(
            "textures/a.ktx2".into(),
            Decision {
                reason: "level 1 fits".into(),
                payload_estimate: None,
                action: TextureAction::RetainMipTail {
                    first_level: 1,
                    target: Dimensions {
                        width: 2048,
                        height: 512,
                    },
                },
            },
        );
        let plan = Plan {
            schema_version: SCHEMA_VERSION,
            source_fingerprint: "synthetic-snapshot".into(),
            rule_revision: "synthetic-rule".into(),
            mode: Mode::Aggressive,
            max_dimension: 2048,
            packages: BTreeMap::from([("example".into(), decisions)]),
        };
        let encoded = serde_json::to_string(&plan).unwrap();
        assert!(
            encoded.find("textures/a.ktx2").unwrap() < encoded.find("textures/z.ktx2").unwrap()
        );
        assert_eq!(serde_json::from_str::<Plan>(&encoded).unwrap(), plan);
    }

    #[test]
    fn v1_plan_preserves_the_saved_mip_decision() {
        let document = json!({
            "schema_version": "V1", "source_fingerprint": "test", "rule_revision": "test",
            "mode": "aggressive", "max_dimension": 2048,
            "packages": {"base": {"a.ktx2": {
                "reason": "level 1 fits",
                "action": {"method": "retain_mip_tail", "first_level": 1,
                           "target": {"width": 2048, "height": 512}}
            }}}
        });
        let plan: Plan = serde_json::from_value(document.clone()).unwrap();
        assert_eq!(
            plan.packages["base"]["a.ktx2"].action,
            TextureAction::RetainMipTail {
                first_level: 1,
                target: Dimensions {
                    width: 2048,
                    height: 512
                },
            }
        );
        assert_eq!(serde_json::to_value(plan).unwrap(), document);
    }

    #[test]
    fn inventory_requires_unique_packages_and_unique_paths_per_package() {
        let texture =
            r#""a.ktx2":{"dimensions":{"width":512,"height":512},"mip_count":1,"vk_format":142}"#;
        let package =
            |textures: &str| format!(r#"{{"package_version":"1","textures":{{{textures}}}}}"#);
        let read = |packages: &str| {
            serde_json::from_str::<Inventory>(&format!(
                r#"{{"schema_version":"V1","source_fingerprint":"test","packages":{{{packages}}}}}"#
            ))
        };

        let base = package(texture);
        let valid = read(&format!(r#""base":{base},"other":{base}"#)).unwrap();
        assert_eq!(valid.packages.len(), 2);
        let err = read(&format!(r#""base":{base},"base":{base}"#)).unwrap_err();
        assert!(err.to_string().contains("base"), "{err}");
        let repeated_path = package(&format!("{texture},{texture}"));
        let err = read(&format!(r#""base":{repeated_path}"#)).unwrap_err();
        assert!(err.to_string().contains("a.ktx2"), "{err}");
    }

    #[test]
    fn plan_requires_unique_packages_and_unique_paths_per_package() {
        let blocked = r#""a.ktx2":{"reason":"no mip fits","action":{"method":"blocked"}}"#;
        let keep = r#""a.ktx2":{"reason":"within cap","action":{"method":"keep","dimensions":{"width":512,"height":512}}}"#;
        let read = |packages: &str| {
            serde_json::from_str::<Plan>(&format!(
                r#"{{"schema_version":"V1","source_fingerprint":"test","rule_revision":"test",
                 "mode":"aggressive","max_dimension":2048,"packages":{{{packages}}}}}"#
            ))
        };

        let valid = read(&format!(r#""base":{{{blocked}}},"other":{{{keep}}}"#)).unwrap();
        assert_eq!(valid.packages.len(), 2);
        let err = read(&format!(r#""base":{{{blocked}}},"base":{{{keep}}}"#)).unwrap_err();
        assert!(err.to_string().contains("base"), "{err}");
        let err = read(&format!(r#""base":{{{blocked},{keep}}}"#)).unwrap_err();
        assert!(err.to_string().contains("a.ktx2"), "{err}");
    }

    #[test]
    fn readers_reject_unknown_and_missing_schema_versions() {
        let mut inventory = json!({"source_fingerprint": "test", "packages": {}});
        let mut plan = json!({
            "source_fingerprint": "test", "packages": {}, "rule_revision": "test",
            "mode": "aggressive", "max_dimension": 2048
        });
        for version in [None, Some(Value::from("V2"))] {
            if let Some(version) = version {
                inventory["schema_version"] = version.clone();
                plan["schema_version"] = version;
            }
            assert!(serde_json::from_value::<Inventory>(inventory.clone()).is_err());
            assert!(serde_json::from_value::<Plan>(plan.clone()).is_err());
        }
    }
}
