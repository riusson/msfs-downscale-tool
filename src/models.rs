use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    pub packages: BTreeMap<String, PackageInventory>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PackageInventory {
    pub package_version: String,
    /// Keyed by slash-separated virtual path within this package.
    pub textures: BTreeMap<String, Texture>,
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

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Plan {
    pub schema_version: SchemaVersion,
    pub source_fingerprint: String,
    pub rule_revision: String,
    pub mode: Mode,
    pub max_dimension: u32,
    /// Same package identifiers and virtual paths as the source inventory.
    pub packages: BTreeMap<String, BTreeMap<String, Decision>>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Decision {
    pub reason: String,
    pub action: TextureAction,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum TextureAction {
    /// Leave the texture and its complete mip chain in the source package.
    Keep { dimensions: Dimensions },
    /// Copy the specified zero-based source level and all smaller levels.
    RetainMipTail {
        first_level: u32,
        target: Dimensions,
    },
    /// No build output is possible; the decision's reason explains why.
    Blocked,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Progress {
    pub schema_version: SchemaVersion,
    pub completed_textures: u64,
    pub total_textures: u64,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BuildReport {
    pub schema_version: SchemaVersion,
    pub source_fingerprint: String,
    pub written_textures: u64,
    /// On-disk texture bytes, excluding sidecars and package metadata.
    pub written_texture_bytes: u64,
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
            },
        );
        decisions.insert(
            "textures/a.ktx2".into(),
            Decision {
                reason: "level 1 fits".into(),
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
