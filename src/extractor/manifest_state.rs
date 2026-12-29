use std::path::{Path, PathBuf};

use file_utils::FileHandler;
use serde_json::{Map, Value, json};

use crate::config::AppConfig;
use crate::error::Result;
use crate::generated::FileDiff;
use crate::manifest::ManiReader;

pub struct ManifestStateExtractor<'a> {
    /// 应用配置
    app: &'a AppConfig,
}

impl<'a> ManifestStateExtractor<'a> {
    pub fn new(app: &'a AppConfig) -> Self {
        Self { app }
    }

    pub fn region_state(&self, reader: &ManiReader, diffs: &[FileDiff]) -> Value {
        let keys = &self.app.task.client.extract_key;
        let default = keys.default.as_str();
        let value = |key: &str| reader.config_value(key).unwrap_or(default).to_string();

        let files: Map<String, Value> = self
            .app
            .task
            .client
            .registry
            .fetch_files
            .iter()
            .filter_map(|name| {
                let entry = diffs.iter().find(|diff| &diff.file_name == name)?;
                Some((
                    name.clone(),
                    json!({
                        "Hash": entry.hash.as_str(),
                        "Version": entry.version,
                        "AdditionalPath": entry.additional_path.as_str(),
                    }),
                ))
            })
            .collect();

        let patch_infos: Vec<Value> = reader
            .patch_infos()
            .iter()
            .map(|info| {
                json!({
                    "patchVersion": info.patch_version,
                    "resourceVersion": info.resource_version.as_str(),
                    "fileCount": info.file_count,
                    "patchSize": info.patch_size,
                })
            })
            .collect();

        json!({
            "RES_VER": reader.config_value(&keys.res_ver),
            "CLIENT_VER": value(&keys.client),
            "CLIENT_VER_COMP_MODE": value(&keys.comp_mode),
            "GAME_VER": value(&keys.game),
            "CLEAR_EXPIRED_FILES": reader.config_value("CLEAR_EXPIRED_FILES"),
            "BIN_DIFF_PATCH_VER": reader.bin_diff_patch_version(),
            "BIN_DIFF_PATCH_INFO": patch_infos,
            "FILES": files,
        })
    }

    pub fn document(&self, regions: &Map<String, Value>) -> Value {
        json!({
            "platform": self.app.global.default_platform.as_str(),
            "regions": regions,
        })
    }

    pub fn output_path(&self) -> PathBuf {
        Path::new(&self.app.task.client.filepath.versions)
            .join(&self.app.task.client.filename.state)
    }

    pub fn save(&self, regions: &Map<String, Value>) -> Result<PathBuf> {
        let path = self.output_path();
        FileHandler::write_json(&self.document(regions), &path)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::ManifestStateExtractor;
    use crate::config::AppConfig;
    use crate::generated::FileDiff;
    use crate::manifest::ManiReader;

    const SAMPLE: &str = "\
        $RES_VER:2610161503
        $CLIENT_VER:2.0.0
        $CLIENT_VER_COMP_MODE:TARGET
        $GAME_VER:2.2.0
        $CLEAR_EXPIRED_FILES:1
        $BIN_DIFF_PATCH_INFO:1|2610192015|99|94653105
        $BIN_DIFF_PATCH_INFO:2|2610201622|6|1024947
        $BIN_DIFF_PATCH_VER:2
        lua.arcx|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|1024|4201
        ";

    fn diff(name: &str, hash: &str, version: i64) -> FileDiff {
        FileDiff {
            file_name: name.to_string(),
            hash: hash.to_string(),
            version,
            additional_path: "path".to_string(),
        }
    }

    #[test]
    fn builds_region_state_from_meta_and_diffs() {
        let app = AppConfig::default();
        let extractor = ManifestStateExtractor::new(&app);
        let reader = ManiReader::from_content(SAMPLE, "ss_win.mani", None);
        let diffs = vec![
            diff("lua.arcx", "lua-hash", 140),
            diff("data.arcx", "data-hash", 141),
            diff("other.bin", "other-hash", 142),
        ];

        let state = extractor.region_state(&reader, &diffs);

        assert_eq!(state["RES_VER"], "2610161503");
        assert_eq!(state["BIN_DIFF_PATCH_VER"], 2);
        assert_eq!(state["CLIENT_VER"], "2.0.0");
        assert_eq!(state["GAME_VER"], "2.2.0");
        assert_eq!(state["CLIENT_VER_COMP_MODE"], "TARGET");
        assert_eq!(state["CLEAR_EXPIRED_FILES"], "1");
        assert_eq!(state["BIN_DIFF_PATCH_INFO"].as_array().unwrap().len(), 2);
        assert_eq!(state["BIN_DIFF_PATCH_INFO"][1]["patchVersion"], 2);
        assert_eq!(
            state["BIN_DIFF_PATCH_INFO"][1]["resourceVersion"],
            "2610201622"
        );
        assert_eq!(state["FILES"]["lua.arcx"]["Hash"], "lua-hash");
        assert_eq!(state["FILES"]["data.arcx"]["Version"], 141);
        assert_eq!(state["FILES"]["data.arcx"]["AdditionalPath"], "path");
        assert!(state["FILES"].get("other.bin").is_none());
    }

    #[test]
    fn keeps_missing_fields_as_null() {
        let app = AppConfig::default();
        let extractor = ManifestStateExtractor::new(&app);
        let reader = ManiReader::from_content("lua.arcx|h|1|2\n", "ss_win.mani", None);

        let state = extractor.region_state(&reader, &[]);

        assert!(state["RES_VER"].is_null());
        assert!(state["BIN_DIFF_PATCH_VER"].is_null());
        assert!(state["CLEAR_EXPIRED_FILES"].is_null());
        assert_eq!(state["BIN_DIFF_PATCH_INFO"].as_array().unwrap().len(), 0);
        assert_eq!(state["CLIENT_VER"], "unknown");
        assert!(state["FILES"].as_object().unwrap().is_empty());
    }

    #[test]
    fn wraps_regions_into_document() {
        let app = AppConfig::default();
        let extractor = ManifestStateExtractor::new(&app);
        let mut regions = Map::new();
        regions.insert("CN".to_string(), json!({"RES_VER": "1"}));

        let doc = extractor.document(&regions);

        assert_eq!(doc["platform"], "win");
        assert_eq!(doc["regions"]["CN"]["RES_VER"], "1");
    }
}
