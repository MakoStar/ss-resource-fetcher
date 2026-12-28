use std::path::PathBuf;

use anyhow::Result;
use serde::Deserialize;

use crate::model::Region;

#[derive(Debug, Clone, Deserialize)]
pub struct CustomFileList {
    /// 区域
    pub region: String,
    /// 资源文件名列表
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UncensorSource {
    /// 配置区域匹配下载
    #[default]
    ConfigRegion,
    /// 指定区域匹配下载
    Region(Region),
    /// 默认地址下载
    DefaultUrl,
    /// 使用自定义文件列表
    CustomFiles {
        /// 自定义文件列表路径
        path: PathBuf,
        /// 区域覆盖项
        region: Option<Region>,
    },
}

impl UncensorSource {
    pub fn resolve(
        region: Option<String>,
        default_url: bool,
        custom_files: bool,
        custom_files_path: Option<PathBuf>,
    ) -> Result<Self> {
        if custom_files {
            let Some(path) = custom_files_path else {
                anyhow::bail!("uncensor --custom requires --path");
            };
            return Ok(Self::CustomFiles {
                path,
                region: normalize_region(region),
            });
        }

        if default_url {
            return Ok(Self::DefaultUrl);
        }

        Ok(match normalize_region(region) {
            Some(region) => Self::Region(region),
            None => Self::ConfigRegion,
        })
    }
}

fn normalize_region(region: Option<String>) -> Option<Region> {
    region
        .filter(|value| !value.trim().is_empty())
        .map(|value| Region::new(value.trim().to_uppercase()))
}
