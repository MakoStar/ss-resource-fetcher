use std::path::{Path, PathBuf};
use std::sync::Arc;

use file_utils::FileHandler;
use futures::stream::{FuturesOrdered, StreamExt};
use indexmap::IndexMap;
use network_manager::HttpFetcher;
use tokio::sync::Semaphore;

use crate::config::AppConfig;
use crate::error::Result;
use crate::manifest::ManiResource;
use crate::model::{DownloadProgress, SEPARATOR};
use crate::storage::push_platform;

#[derive(Clone, Copy)]
enum LogLevel {
    Info,
    Step,
    Warn,
}

struct FileOutcome {
    /// 任务序号
    index: usize,
    /// 任务日志缓冲
    logs: Vec<(LogLevel, String)>,
}

impl FileOutcome {
    /// 创建任务结果
    fn new(index: usize) -> Self {
        Self {
            index,
            logs: Vec::new(),
        }
    }

    /// 记录任务日志
    fn log(&mut self, level: LogLevel, message: String) {
        self.logs.push((level, message));
    }

    /// 按顺序输出任务日志
    fn flush(&self) {
        for (level, message) in &self.logs {
            match level {
                LogLevel::Info => log::info!("{message}"),
                LogLevel::Step => logger::step!("{message}"),
                LogLevel::Warn => log::warn!("{message}"),
            }
        }
    }
}

pub struct DefaultUrlTarget {
    /// 资源基础地址
    resource_base_url: String,
    /// 资源输出目录
    output_dir: PathBuf,
    /// 是否强制覆盖已存在的文件
    overwrite: bool,
    /// 资源下载并发数
    concurrency: usize,
    /// 资源下载器
    requester: HttpFetcher,
}

impl DefaultUrlTarget {
    /// 从配置创建默认地址下载器
    pub fn new(app: &AppConfig, requester: &HttpFetcher) -> Self {
        Self {
            resource_base_url: app.task.uncensor.resource_base_url(None),
            output_dir: push_platform(
                PathBuf::from(&app.task.uncensor.filepath.default),
                &app.global.default_platform,
            ),
            overwrite: app.task.client.flags.op.overwrite_resource,
            concurrency: app.network.download_concurrency(),
            requester: requester.clone(),
        }
    }

    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    /// 并发下载并输出清单资源
    pub async fn download(&self, wanted: &IndexMap<String, ManiResource>) -> Result<()> {
        if self.overwrite {
            logger::tips!("overwrite enabled, resources re-download");
        }

        logger::head!("Fetch uncensor resources");
        log::debug!("[uncensor] base url: {}", self.resource_base_url);

        let total = wanted.len();
        let concurrency = self.concurrency.max(1);
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut pending: FuturesOrdered<_> = wanted
            .iter()
            .enumerate()
            .map(|(index, (name, resource))| {
                let permit = Arc::clone(&semaphore);
                async move {
                    let _guard = permit.acquire().await;
                    self.download_one(index, total, name, resource).await
                }
            })
            .collect();

        while let Some(outcome) = pending.next().await {
            let outcome = outcome?;
            outcome.flush();
            if outcome.index + 1 < total {
                log::debug!("{SEPARATOR}");
            }
        }

        logger::tips!("uncensor pack done, {total} file(s) downloaded");

        Ok(())
    }

    /// 下载单个资源并记录日志
    async fn download_one(
        &self,
        index: usize,
        total: usize,
        name: &str,
        resource: &ManiResource,
    ) -> Result<FileOutcome> {
        let prefix = DownloadProgress::new(index + 1, total).prefix();
        let mut outcome = FileOutcome::new(index);
        let save_path = self.output_dir.join(name);

        if self.is_cached(&save_path, resource, &prefix, name, &mut outcome) {
            return Ok(outcome);
        }

        let url = format!("{}/{}", self.resource_base_url, name);
        let bytes = self
            .requester
            .get_bytes(&url)
            .await
            .inspect_err(|err| log::error!("url={url} fetch error={err}"))?;

        FileHandler::write_bytes(&bytes, &save_path)?;
        outcome.log(
            LogLevel::Info,
            format!("{prefix} {name} - {:.2}KB", bytes.len() as f64 / 1024.0),
        );

        match FileHandler::verify_md5(&save_path, &resource.hash) {
            Ok(()) => outcome.log(
                LogLevel::Info,
                format!("{prefix} MD5 - {}", resource.hash.to_uppercase()),
            ),
            Err(err) => outcome.log(LogLevel::Warn, format!("{prefix} MD5 mismatch: {err}")),
        }

        Ok(outcome)
    }

    /// 判断资源是否已缓存
    fn is_cached(
        &self,
        save_path: &Path,
        resource: &ManiResource,
        prefix: &str,
        name: &str,
        outcome: &mut FileOutcome,
    ) -> bool {
        if self.overwrite {
            return false;
        }

        if !save_path.is_file() {
            outcome.log(
                LogLevel::Step,
                format!("{prefix} {name} not found locally, will download"),
            );
            return false;
        }

        if FileHandler::verify_md5(save_path, &resource.hash).is_ok() {
            outcome.log(LogLevel::Step, format!("{prefix} cached: {name}"));
            true
        } else {
            outcome.log(
                LogLevel::Warn,
                format!("{prefix} {name} MD5 mismatch, will re-download"),
            );
            false
        }
    }
}
