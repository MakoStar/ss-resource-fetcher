use std::collections::HashMap;
use std::time::Duration;

use indexmap::IndexMap;
use network_manager::FetcherConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// 是否验证 TLS 证书
    #[serde(rename = "VERIFY_TLS")]
    pub verify_tls: bool,

    /// 请求超时秒数
    #[serde(rename = "TIMEOUT_SECS")]
    pub timeout_secs: u64,

    /// 总重试次数
    #[serde(rename = "TOTAL_RETRIES")]
    pub total_retries: u32,

    /// 退避基准毫秒
    #[serde(rename = "BACKOFF_BASE_MS")]
    pub backoff_base_ms: u32,

    /// 连接池最大空闲连接数
    #[serde(rename = "POOL_MAX_IDLE")]
    pub pool_max_idle: usize,

    /// 是否启用并发与合并多线程
    #[serde(rename = "ENABLE_CONCURRENCY")]
    pub enable_concurrency: bool,

    /// 资源下载并发数
    #[serde(rename = "CONCURRENCY")]
    pub concurrency: usize,

    /// 补丁合并线程数
    #[serde(rename = "MERGE_THREADS")]
    pub merge_threads: usize,

    /// 最小重试毫秒
    #[serde(rename = "MIN_RETRY_DELAY_MS")]
    pub min_retry_delay_ms: u64,

    /// 最大重试秒数
    #[serde(rename = "MAX_RETRY_DELAY_SECS")]
    pub max_retry_delay_secs: u64,

    /// HTTP 额外请求头
    #[serde(rename = "HEADERS")]
    pub headers: IndexMap<String, String>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        let mut headers = IndexMap::new();
        headers.insert("Accept-Encoding".into(), "identity".into());
        headers.insert("X-Unity-Version".into(), "2022.3.62f2".into());
        headers.insert(
            "User-Agent".into(),
            "UnityPlayer/2022.3.62f2 (UnityWebRequest/1.0, libcurl/8.10.1-DEV)".into(),
        );
        Self {
            verify_tls: false,
            timeout_secs: 180,
            total_retries: 2,
            backoff_base_ms: 1000,
            pool_max_idle: 50,
            enable_concurrency: true,
            concurrency: 16,
            merge_threads: 8,
            min_retry_delay_ms: 500,
            max_retry_delay_secs: 30,
            headers,
        }
    }
}

impl NetworkConfig {
    /// 获取实际下载并发数
    pub fn download_concurrency(&self) -> usize {
        if self.enable_concurrency {
            self.concurrency.max(1)
        } else {
            1
        }
    }

    /// 获取实际合并线程数
    pub fn merge_threads(&self) -> usize {
        if self.enable_concurrency {
            self.merge_threads.max(1)
        } else {
            1
        }
    }

    pub fn build_fetcher_config(&self) -> FetcherConfig {
        let headers: HashMap<_, _> = self
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();

        FetcherConfig::builder()
            .timeout(self.timeout_secs)
            .max_retries(self.total_retries)
            .backoff_base_ms(self.backoff_base_ms)
            .retry_bounds(
                Duration::from_millis(self.min_retry_delay_ms),
                Duration::from_secs(self.max_retry_delay_secs),
            )
            .verify_tls(self.verify_tls)
            .pool_max_idle(self.pool_max_idle)
            .concurrency(self.download_concurrency())
            .headers(headers)
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::NetworkConfig;

    #[test]
    fn concurrency_switch_disables_parallelism() {
        let defaults = NetworkConfig::default();
        assert_eq!(defaults.download_concurrency(), 16);
        assert_eq!(defaults.merge_threads(), 8);

        let mut config = NetworkConfig {
            concurrency: 6,
            merge_threads: 3,
            ..NetworkConfig::default()
        };
        assert_eq!(config.download_concurrency(), 6);
        assert_eq!(config.merge_threads(), 3);
        assert_eq!(config.build_fetcher_config().concurrency, 6);

        config.enable_concurrency = false;
        assert_eq!(config.download_concurrency(), 1);
        assert_eq!(config.merge_threads(), 1);
        assert_eq!(config.build_fetcher_config().concurrency, 1);
    }
}
