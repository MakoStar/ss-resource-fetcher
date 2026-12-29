use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::config::AppConfig;
use crate::error::Result;
use crate::manifest::ManiReader;
use crate::model::Region;

pub struct GameVersionExtractor {
    /// 默认版本键
    default_version_key: String,
    /// 客户端版本键
    client_version_key: String,
    /// 游戏版本键
    game_version_key: String,
    /// 补丁版本键
    patch_version_key: String,
    /// 资源版本键
    res_version_key: String,
    /// 客户端兼容模式键
    comp_mode_key: String,
    /// 补丁清单目录
    patch_metadata_dir: PathBuf,
    /// 平台子目录
    platform: String,
    /// 根清单文件名
    root_manifest_filename: String,
    /// 区域列表
    regions: Vec<Region>,
}

impl GameVersionExtractor {
    pub fn from_app_config(app: &AppConfig) -> Self {
        Self {
            default_version_key: app.task.client.extract_key.default.clone(),
            client_version_key: app.task.client.extract_key.client.clone(),
            game_version_key: app.task.client.extract_key.game.clone(),
            patch_version_key: app.task.client.extract_key.patch.clone(),
            res_version_key: app.task.client.extract_key.res_ver.clone(),
            comp_mode_key: app.task.client.extract_key.comp_mode.clone(),
            patch_metadata_dir: PathBuf::from(&app.task.client.filepath.patch),
            platform: app.global.default_platform.clone(),
            root_manifest_filename: app.task.client.filename.root_mani.clone(),
            regions: app.regions(),
        }
    }

    fn manifest_patch_path(&self, region: &Region) -> PathBuf {
        self.patch_metadata_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(&self.root_manifest_filename)
    }

    pub fn extract_regions(&self) -> Result<Map<String, Value>> {
        logger::head!("Extract client version");

        let mut result = Map::with_capacity(self.regions.len());

        for region in &self.regions {
            let reader = ManiReader::new(self.manifest_patch_path(region), Some(region))?;

            let client_ver = self.config_value(&reader, &self.client_version_key);
            let game_ver = self.config_value(&reader, &self.game_version_key);
            let patch_ver = self.config_value(&reader, &self.patch_version_key);
            let res_ver = self.config_value(&reader, &self.res_version_key);
            let comp_mode = self.config_value(&reader, &self.comp_mode_key);

            log::info!(
                "[{region}] RES_VER={res_ver}, CLIENT_VER={client_ver}, GAME_VER={game_ver}, BIN_DIFF_PATCH_VER={patch_ver}",
            );

            let version = format!("[c{client_ver}_g{game_ver}_p{patch_ver}]");

            let mut inner = Map::new();
            inner.insert("game_ver".to_string(), Value::String(game_ver.to_string()));
            inner.insert(
                "client_ver".to_string(),
                Value::String(client_ver.to_string()),
            );
            inner.insert(
                "patch_num".to_string(),
                Value::String(patch_ver.to_string()),
            );
            inner.insert(
                "resource_ver".to_string(),
                Value::String(res_ver.to_string()),
            );
            inner.insert(
                "comp_mode".to_string(),
                Value::String(comp_mode.to_string()),
            );
            inner.insert("version_str".to_string(), Value::String(version));

            if let Some(info) = reader.patch_infos().last() {
                let latest = serde_json::json!({
                    "patch_version": info.patch_version,
                    "resource_version": info.resource_version,
                    "file_count": info.file_count,
                    "patch_size": info.patch_size,
                });
                inner.insert("latest_patch".to_string(), latest);
            }

            result.insert(region.to_string(), Value::Object(inner));
        }

        Ok(result)
    }

    fn config_value<'r>(&'r self, reader: &'r ManiReader, key: &str) -> &'r str {
        reader
            .get_config_value_by_key(key)
            .unwrap_or(&self.default_version_key)
    }
}
