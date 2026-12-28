use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use anyhow::Context;
use file_utils::FileHandler;
use indexmap::IndexMap;
use network_manager::HttpFetcher;
use qbsdiff::Bspatch;

use crate::config::{AppConfig, ClientRegistryConfig};
use crate::error::{AppError, Result};
use crate::manifest::ManiReader;
use crate::model::{PatchRef, Region, ResourceEntries, apply_order, tier_label};

pub struct PatchMerger {
    /// 待解包文件名
    unpack_filenames: Vec<String>,
    /// 清单输出目录
    manifest_output_dir: PathBuf,
    /// 补丁清单文件名
    patch_manifest_filename: String,
    /// 补丁来源目录
    patch_source_dir: PathBuf,
    /// 解包输出目录
    unpack_output_dir: PathBuf,
    /// 平台子目录
    platform: String,
    /// 根清单文件名
    root_mani_filename: String,
    /// 附加清单文件名
    add_manifest_filename: String,
    /// 清单补丁标签
    update_manifest_patch_tag: String,
    /// 清单扩展名
    manifest_extension: String,
    /// 是否启用正则过滤
    use_resource_regex: bool,
    /// 补丁合并并发数
    concurrency: usize,
    /// 资源注册表
    registry: ClientRegistryConfig,
    /// 补丁清单缓存
    manifest_cache: RwLock<HashMap<Region, Arc<ResourceEntries>>>,
    /// 清单文件缓存
    mani_cache: RwLock<HashMap<PathBuf, Arc<ManiReader>>>,
    /// 区域合并计划缓存
    plans_cache: RwLock<HashMap<Region, Arc<RegionPlans>>>,
    /// 本运行各资源已应用到的补丁步
    progress: RwLock<HashMap<(Region, String), usize>>,
    /// 解码清单文件名
    decoded_manifest_filename: String,
    /// 各区域服务器地址
    servers: IndexMap<Region, String>,
    /// 资源接口路径
    resource_route: String,
    /// 请求客户端
    requester: HttpFetcher,
    /// 解码清单缓存
    decoded_cache: RwLock<HashMap<Region, Arc<ResourceEntries>>>,
    /// 按版本取回的远程清单缓存
    remote_cache: RwLock<HashMap<(Region, u64, String), Arc<ManiReader>>>,
    /// 远程清单下载锁
    remote_lock: Mutex<()>,
    /// 创建时的异步运行时句柄
    runtime: Option<tokio::runtime::Handle>,
}

struct RegionPlans {
    targets: Vec<String>,
    plans: HashMap<String, Vec<String>>,
}

enum Job<'a> {
    Copy(&'a str),
    Steps {
        file: &'a str,
        plan: &'a [String],
        last: usize,
    },
}

enum JobOutcome {
    Cached,
    Copied,
    Merged,
}

/// 日志级别
#[derive(Debug, Clone, Copy)]
enum LogLevel {
    Debug,
    Info,
    Step,
    Warn,
    Error,
}

/// 单个任务的日志缓冲
struct JobLog {
    entries: Vec<(LogLevel, String)>,
}

impl JobLog {
    /// 创建空日志缓冲
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// 记录日志条目
    fn record(&mut self, level: LogLevel, message: String) {
        self.entries.push((level, message));
    }

    /// 记录 debug 日志
    fn debug(&mut self, args: std::fmt::Arguments<'_>) {
        if log::log_enabled!(log::Level::Debug) {
            self.record(LogLevel::Debug, args.to_string());
        }
    }

    /// 记录 info 日志
    fn info(&mut self, args: std::fmt::Arguments<'_>) {
        if log::log_enabled!(log::Level::Info) {
            self.record(LogLevel::Info, args.to_string());
        }
    }

    /// 记录步骤日志
    fn step(&mut self, args: std::fmt::Arguments<'_>) {
        if log::log_enabled!(log::Level::Info) {
            self.record(LogLevel::Step, args.to_string());
        }
    }

    /// 记录 warn 日志
    fn warn(&mut self, args: std::fmt::Arguments<'_>) {
        if log::log_enabled!(log::Level::Warn) {
            self.record(LogLevel::Warn, args.to_string());
        }
    }

    /// 记录 error 日志
    fn error(&mut self, args: std::fmt::Arguments<'_>) {
        if log::log_enabled!(log::Level::Error) {
            self.record(LogLevel::Error, args.to_string());
        }
    }

    /// 按顺序输出日志
    fn flush(&self) {
        for (level, message) in &self.entries {
            match level {
                LogLevel::Debug => log::debug!("{message}"),
                LogLevel::Info => log::info!("{message}"),
                LogLevel::Step => logger::step!("{message}"),
                LogLevel::Warn => log::warn!("{message}"),
                LogLevel::Error => log::error!("{message}"),
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MergeStats {
    /// 完成合并的文件数
    pub merged: usize,
    /// 复制本体的文件数
    pub copied: usize,
    /// 命中缓存跳过的文件数
    pub cached: usize,
}

impl MergeStats {
    /// 任务总数
    pub fn total(&self) -> usize {
        self.merged + self.copied + self.cached
    }

    /// 累加统计
    pub fn add(&mut self, other: &Self) {
        self.merged += other.merged;
        self.copied += other.copied;
        self.cached += other.cached;
    }
}

impl PatchMerger {
    /// 从配置创建合并器
    pub fn from_app_config(app: &AppConfig) -> Self {
        Self {
            unpack_filenames: app.task.client.registry.unpack_files.clone(),
            manifest_output_dir: PathBuf::from(&app.task.client.filepath.manifest),
            patch_manifest_filename: app.task.client.filename.patch_manifest.clone(),
            patch_source_dir: PathBuf::from(&app.task.client.filepath.patch),
            unpack_output_dir: PathBuf::from(&app.task.client.filepath.unpack),
            platform: app.global.default_platform.clone(),
            root_mani_filename: app.task.client.filename.root_mani.clone(),
            add_manifest_filename: app.task.client.filename.add_mani.clone(),
            update_manifest_patch_tag: app.updatetag.m_suffix.clone(),
            manifest_extension: app.extension.mani.clone(),
            use_resource_regex: app.task.client.flags.op.use_resource_regex,
            concurrency: app.network.merge_threads(),
            registry: app.task.client.registry.clone(),
            manifest_cache: RwLock::new(HashMap::new()),
            mani_cache: RwLock::new(HashMap::new()),
            plans_cache: RwLock::new(HashMap::new()),
            progress: RwLock::new(HashMap::new()),
            decoded_manifest_filename: app.task.client.filename.decoded_manifest.clone(),
            servers: app.server_urls(),
            resource_route: app.task.client.route.resource.clone(),
            requester: HttpFetcher::new(&app.build_fetcher_config()),
            decoded_cache: RwLock::new(HashMap::new()),
            remote_cache: RwLock::new(HashMap::new()),
            remote_lock: Mutex::new(()),
            runtime: tokio::runtime::Handle::try_current().ok(),
        }
    }

    /// 输出补丁层级信息
    pub fn report_tiers(&self, region: &Region) -> Result<()> {
        let path = self.root_mani_path(region);
        if !path.exists() {
            log::warn!(
                "[{region}] root mani missing, skip tier report: {}",
                self.root_mani_filename
            );
            return Ok(());
        }

        let mani = self.load_mani(region, &path)?;
        let infos = mani.patch_infos();

        if infos.is_empty() {
            return Ok(());
        }

        logger::head!("Patch tiers {region}");

        let declared = mani.bin_diff_patch_version().unwrap_or(0);
        let files: u64 = infos.iter().map(|info| info.file_count).sum();
        let total: u64 = infos.iter().map(|info| info.patch_size).sum();

        log::info!(
            "[{region}] {} tier(s), {files} file(s), {:.2}MB",
            infos.len(),
            total as f64 / 1024.0 / 1024.0
        );

        for info in infos {
            log::debug!(
                "[{region}] tier {}/{} res={} files={} size={:.2}MB",
                info.patch_version,
                declared,
                info.resource_version,
                info.file_count,
                info.patch_size as f64 / 1024.0 / 1024.0
            );
        }

        if declared != infos.len() as u64 {
            log::warn!("[{region}] patch ver {declared} != {} tier(s)", infos.len());
        }

        if let Some(latest) = self.latest_tier(region)
            && latest > declared
        {
            log::warn!("[{region}] tier {latest} beyond declared {declared}");
        }

        if mani.clear_expired_files() {
            logger::tips!("[{region}] filter outdated patches, keep p{declared}, {files} file(s)");
        }

        Ok(())
    }

    /// 最新补丁层级
    fn latest_tier(&self, region: &Region) -> Option<u64> {
        let entries = self.load_patch_manifest(region).ok()?;

        entries
            .keys()
            .map(|name| self.registry.patch_sequence(name))
            .max()
    }

    /// 根清单文件路径
    fn root_mani_path(&self, region: &Region) -> PathBuf {
        self.patch_source_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(&self.root_mani_filename)
    }

    /// 执行指定层级的合并任务
    pub fn apply_tier(&self, region: &Region, tier: u64) -> Result<MergeStats> {
        let plans = self.load_plans(region)?;
        let mut jobs = Vec::new();

        for file_name in &plans.targets {
            let plan = &plans.plans[file_name];

            if tier == 0 {
                if plan.is_empty() {
                    jobs.push(Job::Copy(file_name));
                }
                continue;
            }

            let in_tier = |name: &str| self.registry.patch_sequence(name) == tier;
            let Some(last) = plan.iter().rposition(|name| in_tier(name)) else {
                continue;
            };

            if self
                .applied_step(region, file_name)
                .is_some_and(|step| step >= last)
            {
                continue;
            }

            jobs.push(Job::Steps {
                file: file_name,
                plan,
                last,
            });
        }

        if jobs.is_empty() {
            return Ok(MergeStats::default());
        }

        logger::tier!("merge {} - {} job(s)", tier_label(tier), jobs.len());
        let mut stats = MergeStats::default();
        let chunk_size = self.concurrency.max(1);

        for chunk in jobs.chunks(chunk_size) {
            let results = thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|job| {
                        scope.spawn(|| {
                            let mut log = JobLog::new();
                            let outcome = self.process_job(region, job, &mut log);
                            (outcome, log)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| handle.join().unwrap())
                    .collect::<Vec<_>>()
            });

            for (outcome, log) in results {
                log.flush();
                let outcome = outcome?;
                match outcome {
                    JobOutcome::Copied => stats.copied += 1,
                    JobOutcome::Merged => stats.merged += 1,
                    JobOutcome::Cached => stats.cached += 1,
                }
            }
        }

        Ok(stats)
    }

    /// 处理单个合并任务
    fn process_job(&self, region: &Region, job: &Job<'_>, log: &mut JobLog) -> Result<JobOutcome> {
        match job {
            Job::Copy(file) => {
                if self.copy_original_file(region, file, log)? {
                    Ok(JobOutcome::Copied)
                } else {
                    Ok(JobOutcome::Cached)
                }
            }
            Job::Steps { file, plan, last } => {
                let final_step = plan.len() - 1;
                let output_path = self.unpacked_path(region, file);
                let applied = self.applied_step(region, file);

                if applied.is_none()
                    && self.verify_cached_output(
                        region,
                        file,
                        &plan[final_step],
                        &output_path,
                        log,
                    )?
                {
                    self.set_applied_step(region, file, final_step);
                    return Ok(JobOutcome::Cached);
                }

                if applied.is_some_and(|step| step >= *last) {
                    log.step(format_args!("[{region}] cached: {file}"));
                    return Ok(JobOutcome::Cached);
                }

                let start = match applied {
                    Some(step) => step + 1,
                    None => match self.detect_output_step(
                        region,
                        file,
                        plan,
                        final_step,
                        &output_path,
                        log,
                    ) {
                        Some(step) if step >= *last => {
                            self.set_applied_step(region, file, step);
                            log.step(format_args!("[{region}] cached: {file}"));
                            return Ok(JobOutcome::Cached);
                        }
                        Some(step) => step + 1,
                        None => 0,
                    },
                };

                if start == 0 {
                    self.run_full_steps(region, file, plan, *last, log)?;
                } else {
                    match self.run_incremental_steps(region, file, plan, start, *last, log) {
                        Ok(()) => {}
                        Err(err) => {
                            log.warn(format_args!(
                                "[{region}] {file} incremental merge failed - retry full merge: {err}"
                            ));
                            self.run_full_steps(region, file, plan, *last, log)?;
                        }
                    }
                }

                Ok(JobOutcome::Merged)
            }
        }
    }

    /// 从头到尾合并计划内的补丁
    fn run_full_steps(
        &self,
        region: &Region,
        file_name: &str,
        plan: &[String],
        last: usize,
        log: &mut JobLog,
    ) -> Result<()> {
        let output_path = self.unpacked_path(region, file_name);
        FileHandler::resolve_path(&output_path)?;

        let origin_path = self.patch_path(region, file_name);
        let mut merged = false;

        for (step, patch_name) in plan[..=last].iter().enumerate() {
            if self.registry.is_new_file_patch(patch_name) {
                log.debug(format_args!(
                    "[{region}] {file_name} new file: {patch_name}, no merge"
                ));
                self.replace_with_new_file(region, file_name, patch_name, &output_path, log)?;
                merged = true;
                continue;
            }

            if !merged {
                self.ensure_origin_exists(&origin_path)?;
            }

            let base_path = if merged {
                output_path.as_path()
            } else {
                origin_path.as_path()
            };
            self.merge_patch_step(region, file_name, patch_name, base_path, &output_path, log)
                .with_context(|| format!("Merge step {step} failed for patch: {patch_name}"))?;
            merged = true;
        }

        self.set_applied_step(region, file_name, last);

        Ok(())
    }

    /// 以本地输出为基底增量合并
    fn run_incremental_steps(
        &self,
        region: &Region,
        file_name: &str,
        plan: &[String],
        start: usize,
        last: usize,
        log: &mut JobLog,
    ) -> Result<()> {
        let output_path = self.unpacked_path(region, file_name);
        FileHandler::resolve_path(&output_path)?;

        for (offset, patch_name) in plan[start..=last].iter().enumerate() {
            let step = start + offset;

            if self.registry.is_new_file_patch(patch_name) {
                log.debug(format_args!(
                    "[{region}] {file_name} new file: {patch_name}, no merge"
                ));
                self.replace_with_new_file(region, file_name, patch_name, &output_path, log)?;
                continue;
            }

            self.merge_patch_step(
                region,
                file_name,
                patch_name,
                &output_path,
                &output_path,
                log,
            )
            .with_context(|| format!("Merge step {step} failed for patch: {patch_name}"))?;
        }

        self.set_applied_step(region, file_name, last);

        Ok(())
    }

    /// 探测本地输出所处步骤
    fn detect_output_step(
        &self,
        region: &Region,
        file_name: &str,
        plan: &[String],
        final_step: usize,
        output_path: &Path,
        log: &mut JobLog,
    ) -> Option<usize> {
        if !output_path.is_file() || final_step == 0 {
            return None;
        }

        let actual = FileHandler::compute_md5(output_path)?;

        for step in (0..final_step).rev() {
            let Some(expected) = self.lookup_resource_hash(region, file_name, &plan[step]) else {
                continue;
            };

            if actual.eq_ignore_ascii_case(&expected) {
                log.debug(format_args!(
                    "[{region}] {file_name} output matches step {step}"
                ));
                return Some(step);
            }
        }

        None
    }

    /// 读取已应用补丁步
    fn applied_step(&self, region: &Region, file_name: &str) -> Option<usize> {
        self.progress
            .read()
            .unwrap()
            .get(&(region.clone(), file_name.to_string()))
            .copied()
    }

    /// 记录已应用补丁步
    fn set_applied_step(&self, region: &Region, file_name: &str, step: usize) {
        self.progress
            .write()
            .unwrap()
            .insert((region.clone(), file_name.to_string()), step);
    }

    /// 获取解包目标列表
    fn unpack_targets(&self, region: &Region) -> Result<Vec<String>> {
        if !self.use_resource_regex {
            return Ok(self.unpack_filenames.clone());
        }

        let manifest = self.load_patch_manifest(region)?;
        let names = manifest.keys().map(String::as_str);

        let mut targets: Vec<_> = names
            .clone()
            .filter(|key| self.registry.is_base_resource(key))
            .chain(
                names
                    .filter(|key| self.registry.is_new_file_patch(key))
                    .filter_map(|key| self.registry.patch_base_name(key)),
            )
            .filter(|name| !name.ends_with(&self.manifest_extension))
            .map(str::to_string)
            .collect();

        targets.sort();
        targets.dedup();

        Ok(targets)
    }

    /// 加载区域合并计划
    fn load_plans(&self, region: &Region) -> Result<Arc<RegionPlans>> {
        if let Some(cached) = self.plans_cache.read().unwrap().get(region) {
            return Ok(Arc::clone(cached));
        }

        let targets = self.unpack_targets(region)?;
        let mut plans = HashMap::new();

        for file_name in &targets {
            plans.insert(file_name.clone(), self.merge_plan(region, file_name)?);
        }

        let plans = Arc::new(RegionPlans { targets, plans });
        self.plans_cache
            .write()
            .unwrap()
            .insert(region.clone(), Arc::clone(&plans));

        Ok(plans)
    }

    /// 构建单个资源的补丁计划
    fn merge_plan(&self, region: &Region, file_name: &str) -> Result<Vec<String>> {
        let manifest = self.load_patch_manifest(region)?;
        let suffix = format!(".{file_name}");

        let patches: Vec<_> = manifest
            .iter()
            .filter(|(key, _)| key.as_str() != file_name && key.ends_with(&suffix))
            .map(|(key, entry)| PatchRef::new(&self.registry, key, entry.version))
            .collect();

        let base_version = manifest.get(file_name).map(|entry| entry.version);
        let plan = apply_order(base_version, &patches, |name| {
            self.registry.is_new_file_patch(name)
        });

        Ok(plan.into_iter().map(str::to_string).collect())
    }

    /// 用新文件补丁替换本地输出
    fn replace_with_new_file(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
        output_path: &Path,
        log: &mut JobLog,
    ) -> Result<()> {
        let patch_path = self.patch_path(region, patch_name);
        let expected_hash = self.expected_resource_hash(region, file_name, patch_name, log)?;

        FileHandler::copy_file(&patch_path, output_path)?;

        log.step(format_args!("[{region}] merge: {file_name}"));
        log.debug(format_args!(
            "[{region}] {file_name} replaced by {patch_name} (new file)"
        ));
        if let Some(expected) = &expected_hash
            && !Self::verify_hash(region, output_path, expected, Some(patch_name), log)
        {
            return Err(AppError::message(format!(
                "Hash mismatch after replace: {patch_name}"
            )));
        }

        Ok(())
    }

    /// 应用单个补丁并校验
    fn merge_patch_step(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
        base_path: &Path,
        output_path: &Path,
        log: &mut JobLog,
    ) -> Result<()> {
        let patch_path = self.patch_path(region, patch_name);
        let expected_hash = self.expected_resource_hash(region, file_name, patch_name, log)?;

        let patch_hash = FileHandler::compute_md5(&patch_path).with_context(|| {
            format!("Failed to compute MD5 for patch: {}", patch_path.display())
        })?;
        log.debug(format_args!("[{region}] {patch_name} hex: {patch_hash}"));

        let base_data = Self::read_file(base_path)?;
        let patch_data = Self::read_file(&patch_path)?;

        let merged = apply_bsdiff(&base_data, &patch_data, patch_name)?;
        std::fs::write(output_path, &merged)
            .with_context(|| format!("Failed to write merged result: {}", output_path.display()))?;

        log.step(format_args!("[{region}] merge: {file_name}"));
        if let Some(expected) = &expected_hash {
            log.debug(format_args!(
                "[{region}] {file_name} merged hex: {expected}"
            ));
            if !Self::verify_hash(region, output_path, expected, Some(patch_name), log) {
                return Err(AppError::message(format!(
                    "Hash mismatch after merge: {patch_name}"
                )));
            }
        } else {
            log.warn(format_args!(
                "[{region}] merged {patch_name} without hash verification"
            ));
        }

        Ok(())
    }

    /// 复制本体文件并返回是否写入
    fn copy_original_file(
        &self,
        region: &Region,
        file_name: &str,
        log: &mut JobLog,
    ) -> Result<bool> {
        let output_path = self.unpacked_path(region, file_name);
        let expected_hash = self.expected_original_hash(region, file_name, log)?;

        if output_path.is_file() {
            log.debug(format_args!(
                "[{region}] {file_name} already exists, verifying expected hash"
            ));
            if Self::check_hash(&output_path, &expected_hash) == Some(true) {
                log.step(format_args!("[{region}] cached: {file_name}"));
                log.info(format_args!("[{region}] hash ok: {file_name}"));
                return Ok(false);
            }
            log.debug(format_args!(
                "[{region}] {file_name} hash mismatch, overwriting with the source file"
            ));
        }

        let origin_path = self.patch_path(region, file_name);
        self.ensure_origin_exists(&origin_path)?;

        let origin_hash = FileHandler::compute_md5(&origin_path)
            .with_context(|| format!("Failed to compute MD5 for: {}", origin_path.display()))?;
        log.debug(format_args!(
            "[{region}] {file_name} no merge required, hex: {origin_hash}"
        ));

        FileHandler::copy_file(&origin_path, &output_path)?;

        log.step(format_args!("[{region}] copy: {file_name}"));
        if !Self::verify_hash(region, &output_path, &expected_hash, Some(file_name), log) {
            return Err(AppError::message(format!(
                "Hash mismatch original file: {file_name}"
            )));
        }

        Ok(true)
    }

    /// 校验本地输出是否已是最终状态
    fn verify_cached_output(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
        output_path: &Path,
        log: &mut JobLog,
    ) -> Result<bool> {
        if !output_path.is_file() {
            log.debug(format_args!(
                "[{region}] {file_name} output not found, will generate"
            ));
            return Ok(false);
        }

        let Some(expected_hash) =
            self.expected_resource_hash(region, file_name, patch_name, log)?
        else {
            return Ok(false);
        };

        log.debug(format_args!(
            "[{region}] {file_name} verifying cached output"
        ));
        log.debug(format_args!("[{region}] latest patch: {patch_name}"));
        log.debug(format_args!("[{region}] expected hex: {expected_hash}"));

        if Self::check_hash(output_path, &expected_hash) == Some(true) {
            log.step(format_args!("[{region}] cached: {file_name}"));
            log.info(format_args!("[{region}] hash ok: {file_name}"));
            return Ok(true);
        }

        log.debug(format_args!(
            "[{region}] {file_name} output hash differs from final, checking base"
        ));

        Ok(false)
    }

    /// 查询补丁步期望hash
    fn lookup_resource_hash(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
    ) -> Option<String> {
        let mani_path = self.update_mani_path(region, file_name, patch_name);

        if let Ok(hash) = self.read_resource_hash(region, &mani_path, file_name) {
            return Some(hash);
        }

        match self.expected_hash_for_patch(region, file_name, patch_name) {
            Ok(Some(hash)) => Some(hash),
            _ => None,
        }
    }

    /// 查询补丁步期望hash
    fn expected_resource_hash(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
        log: &mut JobLog,
    ) -> Result<Option<String>> {
        let mani_path = self.update_mani_path(region, file_name, patch_name);

        if let Ok(hash) = self.read_resource_hash(region, &mani_path, file_name) {
            return Ok(Some(hash));
        }

        match self.expected_hash_for_patch(region, file_name, patch_name) {
            Ok(Some(hash)) => {
                log.debug(format_args!(
                    "[{region}] {file_name} hash from version manifest"
                ));
                Ok(Some(hash))
            }
            Ok(None) => {
                log.warn(format_args!(
                    "[{region}] {file_name} absent from {}",
                    mani_path.display()
                ));
                log.warn(format_args!("[{region}] skip hash verification"));
                Ok(None)
            }
            Err(err) => {
                log.warn(format_args!(
                    "[{region}] {file_name} absent from {} and version lookup failed: {err}",
                    mani_path.display()
                ));
                log.warn(format_args!("[{region}] skip hash verification"));
                Ok(None)
            }
        }
    }

    /// 远程清单中查询期望hash
    fn expected_hash_for_patch(
        &self,
        region: &Region,
        file_name: &str,
        patch_name: &str,
    ) -> Result<Option<String>> {
        let entries = self.load_decoded_manifest(region)?;
        let Some(entry) = entries.get(patch_name) else {
            return Ok(None);
        };

        if entry.additional_path.is_empty() {
            return Ok(None);
        }

        let mani_name = format!(
            "{}.{}",
            self.mani_prefix(file_name, patch_name),
            self.root_mani_filename
        );
        let reader = self.remote_mani(region, entry.version, &entry.additional_path, &mani_name)?;

        Ok(reader
            .get_resource_hash_by_patch(file_name)
            .map(|hash| hash.to_string()))
    }

    /// 加载解码清单
    fn load_decoded_manifest(&self, region: &Region) -> Result<Arc<ResourceEntries>> {
        if let Some(cached) = self.decoded_cache.read().unwrap().get(region) {
            return Ok(Arc::clone(cached));
        }

        let path = self
            .manifest_output_dir
            .join(region.as_str())
            .join(&self.decoded_manifest_filename);
        let entries = FileHandler::read_json::<ResourceEntries>(&path)
            .with_context(|| format!("Failed to read decoded manifest: {}", path.display()))?;
        let entries = Arc::new(entries);

        self.decoded_cache
            .write()
            .unwrap()
            .insert(region.clone(), Arc::clone(&entries));

        Ok(entries)
    }

    /// 下载并缓存远程清单
    fn remote_mani(
        &self,
        region: &Region,
        version: u64,
        additional_path: &str,
        mani_name: &str,
    ) -> Result<Arc<ManiReader>> {
        let key = (
            region.clone(),
            version,
            format!("{additional_path}/{mani_name}"),
        );
        if let Some(cached) = self.remote_cache.read().unwrap().get(&key) {
            return Ok(Arc::clone(cached));
        }

        let _guard = self.remote_lock.lock().unwrap();
        if let Some(cached) = self.remote_cache.read().unwrap().get(&key) {
            return Ok(Arc::clone(cached));
        }

        let path = self
            .patch_source_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(version.to_string())
            .join(additional_path)
            .join(mani_name);

        if !path.is_file() {
            let url = self.remote_mani_url(region, version, additional_path, mani_name)?;
            let bytes = self
                .fetch_remote_bytes(&url)
                .with_context(|| format!("Failed to fetch manifest: {url}"))?;

            FileHandler::write_bytes(&bytes, &path)?;
        }

        let reader = Arc::new(ManiReader::new(&path, Some(region))?);
        self.remote_cache
            .write()
            .unwrap()
            .insert(key, Arc::clone(&reader));

        Ok(reader)
    }

    /// 工作线程请求远程资源
    fn fetch_remote_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let future = self.requester.get_bytes(url);

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return Ok(tokio::task::block_in_place(|| handle.block_on(future))?);
        }

        if let Some(handle) = &self.runtime {
            return Ok(handle.block_on(future)?);
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(future)?)
    }

    /// 拼接远程清单地址
    fn remote_mani_url(
        &self,
        region: &Region,
        version: u64,
        additional_path: &str,
        mani_name: &str,
    ) -> Result<String> {
        let server = self
            .servers
            .get(region)
            .ok_or_else(|| AppError::MissingServer(region.to_string()))?;

        Ok([
            server.trim_end_matches('/'),
            self.resource_route.trim_matches('/'),
            &version.to_string(),
            additional_path.trim_matches('/'),
            mani_name.trim_start_matches('/'),
        ]
        .join("/"))
    }

    /// 查询本体资源期望 hash
    fn expected_original_hash(
        &self,
        region: &Region,
        file_name: &str,
        log: &mut JobLog,
    ) -> Result<String> {
        let mani_path = self.add_mani_path(region);

        match self.read_resource_hash(region, &mani_path, file_name) {
            Ok(hash) => Ok(hash),
            Err(err) if !self.use_resource_regex => Err(err),
            Err(err) => self.fallback_hash(region, file_name, err, log),
        }
    }

    /// 从补丁清单回退查询 hash
    fn fallback_hash(
        &self,
        region: &Region,
        file_name: &str,
        cause: AppError,
        log: &mut JobLog,
    ) -> Result<String> {
        if !self.use_resource_regex {
            log.warn(format_args!(
                "[{region}] no hash for {file_name}, use patch manifest"
            ));
        }

        let manifest = self.load_patch_manifest(region)?;

        manifest
            .get(file_name)
            .map(|entry| {
                log.debug(format_args!(
                    "[{region}] {file_name} hash fallback from patch manifest: {}",
                    entry.hash
                ));
                entry.hash.clone()
            })
            .ok_or_else(|| {
                AppError::message(format!(
                    "[{region}] hash fallback failed for '{file_name}': missing from patch manifest too (cause: {cause})"
                ))
            })
    }

    /// 补丁清单路径
    fn patch_manifest_path(&self, region: &Region) -> PathBuf {
        self.manifest_output_dir
            .join(region.as_str())
            .join(&self.patch_manifest_filename)
    }

    /// 补丁来源路径
    fn patch_path(&self, region: &Region, patch_name: &str) -> PathBuf {
        self.patch_source_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(patch_name)
    }

    /// 解包输出路径
    fn unpacked_path(&self, region: &Region, patch_name: &str) -> PathBuf {
        self.unpack_output_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(patch_name)
    }

    /// 清单文件路径
    fn mani_file_path(&self, region: &Region, prefix: &str) -> PathBuf {
        let filename = format!("{prefix}.{}", self.root_mani_filename);
        self.patch_source_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(filename)
    }

    /// 补丁更新清单路径
    fn update_mani_path(&self, region: &Region, file_name: &str, patch_name: &str) -> PathBuf {
        let mani_prefix = self.mani_prefix(file_name, patch_name);

        self.mani_file_path(region, &mani_prefix)
    }

    /// 计算清单补丁前缀
    fn mani_prefix(&self, file_name: &str, patch_name: &str) -> String {
        let suffix = format!(".{file_name}");
        let patch = patch_name.strip_suffix(&suffix).unwrap_or(patch_name);
        let stem = patch.rsplit_once('_').map_or(patch, |(prefix, _)| prefix);

        format!("{stem}{}", self.update_manifest_patch_tag)
    }

    /// 附加清单路径
    fn add_mani_path(&self, region: &Region) -> PathBuf {
        let filename = if self.use_resource_regex {
            &self.root_mani_filename
        } else {
            &self.add_manifest_filename
        };

        self.patch_source_dir
            .join(region.as_str())
            .join(&self.platform)
            .join(filename)
    }

    /// 加载补丁清单
    fn load_patch_manifest(&self, region: &Region) -> Result<Arc<ResourceEntries>> {
        if let Some(cached) = self.manifest_cache.read().unwrap().get(region) {
            return Ok(Arc::clone(cached));
        }

        let path = self.patch_manifest_path(region);
        let entries = FileHandler::read_json::<ResourceEntries>(&path)
            .with_context(|| format!("Failed to read patch manifest: {}", path.display()))?;

        let cached = Arc::new(entries);
        self.manifest_cache
            .write()
            .unwrap()
            .insert(region.clone(), Arc::clone(&cached));

        Ok(cached)
    }

    /// 加载清单文件
    fn load_mani(&self, region: &Region, mani_path: &Path) -> Result<Arc<ManiReader>> {
        if let Some(cached) = self.mani_cache.read().unwrap().get(mani_path) {
            return Ok(Arc::clone(cached));
        }

        let reader = ManiReader::new(mani_path, Some(region))?;
        let cached = Arc::new(reader);
        self.mani_cache
            .write()
            .unwrap()
            .insert(mani_path.to_path_buf(), Arc::clone(&cached));

        Ok(cached)
    }

    /// 读取资源期望 hash
    fn read_resource_hash(
        &self,
        region: &Region,
        mani_path: &Path,
        file_name: &str,
    ) -> Result<String> {
        let reader = self.load_mani(region, mani_path)?;

        reader
            .get_resource_hash_by_patch(file_name)
            .map(|hash| hash.to_string())
            .ok_or_else(|| {
                AppError::message(format!(
                    "Resource '{file_name}' not found in mani: {}",
                    mani_path.display()
                ))
            })
    }

    /// 读取文件内容
    fn read_file(path: &Path) -> Result<Vec<u8>> {
        std::fs::read(path)
            .with_context(|| format!("Failed to read: {}", path.display()))
            .map_err(AppError::from)
    }

    /// 确保本体文件存在
    fn ensure_origin_exists(&self, origin_path: &Path) -> Result<()> {
        if origin_path.is_file() {
            return Ok(());
        }

        Err(AppError::message(format!(
            "Origin patch not found: {}",
            origin_path.display()
        )))
    }

    /// 比较文件 md5
    fn check_hash(path: &Path, expected: &str) -> Option<bool> {
        if !path.is_file() {
            return None;
        }
        FileHandler::compute_md5(path).map(|actual| actual.eq_ignore_ascii_case(expected))
    }

    /// 校验文件 md5 并记录日志
    fn verify_hash(
        region: &Region,
        path: impl AsRef<Path>,
        expected: &str,
        label: Option<&str>,
        log: &mut JobLog,
    ) -> bool {
        let path = path.as_ref();
        let label = label.unwrap_or_default();

        match Self::check_hash(path, expected) {
            Some(true) => {
                log.info(format_args!("[{region}] hash ok: {label}"));
                true
            }
            Some(false) => {
                let actual = FileHandler::compute_md5(path).unwrap_or_default();
                log.warn(format_args!(
                    "[{region}] hash mismatch: {label} actual: {actual} want: {expected}"
                ));
                false
            }
            None => {
                if !path.is_file() {
                    log.warn(format_args!("[{region}] missing file: {}", path.display()));
                } else {
                    log.error(format_args!("[{region}] md5 failed: {}", path.display()));
                }
                false
            }
        }
    }
}

/// 应用 bsdiff 补丁
pub fn apply_bsdiff(base: &[u8], patch: &[u8], patch_name: &str) -> Result<Vec<u8>> {
    let patcher =
        Bspatch::new(patch).with_context(|| format!("Invalid bsdiff patch: {patch_name}"))?;

    let mut output = Vec::with_capacity(patcher.hint_target_size() as usize);
    patcher
        .apply(base, Cursor::new(&mut output))
        .with_context(|| format!("bsdiff apply failed: {patch_name}"))?;

    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use qbsdiff::Bsdiff;

    use super::{PatchMerger, apply_bsdiff};
    use crate::config::AppConfig;
    use crate::model::{Region, ResourceEntries, ResourceEntry};

    /// 生成bsdiff补丁
    fn patch_of(base: &[u8], target: &[u8]) -> Vec<u8> {
        let mut patch = Vec::new();
        Bsdiff::new(base, target)
            .compare(std::io::Cursor::new(&mut patch))
            .expect("qbsdiff should produce a patch");
        patch
    }

    /// 计算十六进制md5
    fn md5_hex(data: &[u8]) -> String {
        use md5::{Digest, Md5};
        hex::encode(Md5::digest(data))
    }

    /// 写入测试文件
    fn write_file(path: &Path, data: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, data).unwrap();
    }

    /// 写入测试清单
    fn write_mani(path: &Path, file_name: &str, hash: &str) {
        write_file(path, format!("{file_name}|{hash}|1|4201\n").as_bytes());
    }

    /// 构造资源条目
    fn resource_entry(name: &str, hash: &str, version: u64) -> ResourceEntry {
        ResourceEntry {
            file_name: name.to_string(),
            hash: hash.to_string(),
            version,
            additional_path: String::new(),
        }
    }

    /// 构造合并测试环境
    fn merge_fixture(
        origin: &[u8],
        mid: &[u8],
        latest: &[u8],
    ) -> (tempfile::TempDir, PatchMerger, Region, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest_dir = root.join("Manifest");
        let patch_dir = root.join("Metadata");
        let unpack_dir = root.join("Unpack");
        let region = Region::new("JP");
        let platform_root = patch_dir.join(region.as_str()).join("win");

        let patch1 = patch_of(origin, mid);
        let patch2 = patch_of(mid, latest);
        write_file(&platform_root.join("p_1_u.res.bin"), &patch1);
        write_file(&platform_root.join("p_2_u.res.bin"), &patch2);
        write_file(&platform_root.join("res.bin"), origin);
        write_mani(
            &platform_root.join("p_1_m.ss_win.mani"),
            "res.bin",
            &md5_hex(mid),
        );
        write_mani(
            &platform_root.join("p_2_m.ss_win.mani"),
            "res.bin",
            &md5_hex(latest),
        );
        write_mani(
            &platform_root.join("ss_win_add.mani"),
            "res.bin",
            &md5_hex(origin),
        );

        let mut entries = ResourceEntries::new();
        entries.insert(
            "res.bin".into(),
            resource_entry("res.bin", &md5_hex(origin), 1),
        );
        entries.insert(
            "p_1_u.res.bin".into(),
            resource_entry("p_1_u.res.bin", &md5_hex(&patch1), 2),
        );
        entries.insert(
            "p_2_u.res.bin".into(),
            resource_entry("p_2_u.res.bin", &md5_hex(&patch2), 3),
        );

        let manifest_path = manifest_dir
            .join(region.as_str())
            .join("win_patch_manifest.json");
        std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
        file_utils::FileHandler::write_json(&entries, &manifest_path).unwrap();

        let mut app = AppConfig::default();
        app.task.client.registry.unpack_files = vec!["res.bin".into()];
        app.task.client.flags.op.use_resource_regex = false;
        app.task.client.filepath.manifest = manifest_dir.to_string_lossy().to_string();
        app.task.client.filepath.patch = patch_dir.to_string_lossy().to_string();
        app.task.client.filepath.unpack = unpack_dir.to_string_lossy().to_string();
        app.task.client.filename.patch_manifest = "win_patch_manifest.json".into();
        app.task.client.filename.root_mani = "ss_win.mani".into();
        app.task.client.filename.add_mani = "ss_win_add.mani".into();
        app.network.concurrency = 4;

        let merger = PatchMerger::from_app_config(&app);
        let origin_path = platform_root.join("res.bin");

        (dir, merger, region, origin_path)
    }

    #[test]
    fn incremental_merge_reuses_matching_output_base() {
        let origin = b"origin payload".repeat(32);
        let mid = b"mid payload".repeat(32);
        let latest = b"latest payload".repeat(32);
        let (dir, merger, region, origin_path) = merge_fixture(&origin, &mid, &latest);
        let output = dir
            .path()
            .join("Unpack")
            .join("JP")
            .join("win")
            .join("res.bin");
        write_file(&output, &mid);
        std::fs::remove_file(&origin_path).unwrap();
        std::fs::remove_file(dir.path().join("Metadata/JP/win/p_1_u.res.bin")).unwrap();

        let stats = merger.apply_tier(&region, 2).unwrap();

        assert_eq!(stats.merged, 1);
        assert_eq!(std::fs::read(&output).unwrap(), latest);
    }

    #[test]
    fn full_merge_builds_from_origin_when_output_missing() {
        let origin = b"origin payload".repeat(32);
        let mid = b"mid payload".repeat(32);
        let latest = b"latest payload".repeat(32);
        let (dir, merger, region, _origin_path) = merge_fixture(&origin, &mid, &latest);
        let output = dir
            .path()
            .join("Unpack")
            .join("JP")
            .join("win")
            .join("res.bin");

        let stats = merger.apply_tier(&region, 2).unwrap();

        assert_eq!(stats.merged, 1);
        assert_eq!(std::fs::read(&output).unwrap(), latest);
    }

    #[test]
    fn cached_output_matching_final_hash_skips_merge() {
        let origin = b"origin payload".repeat(32);
        let mid = b"mid payload".repeat(32);
        let latest = b"latest payload".repeat(32);
        let (dir, merger, region, origin_path) = merge_fixture(&origin, &mid, &latest);
        let output = dir
            .path()
            .join("Unpack")
            .join("JP")
            .join("win")
            .join("res.bin");
        write_file(&output, &latest);
        std::fs::remove_file(&origin_path).unwrap();
        std::fs::remove_file(dir.path().join("Metadata/JP/win/p_1_u.res.bin")).unwrap();
        std::fs::remove_file(dir.path().join("Metadata/JP/win/p_2_u.res.bin")).unwrap();

        let stats = merger.apply_tier(&region, 2).unwrap();

        assert_eq!(stats.cached, 1);
        assert_eq!(stats.merged, 0);
        assert_eq!(std::fs::read(&output).unwrap(), latest);
    }

    #[test]
    fn incremental_failure_falls_back_to_full_merge() {
        let origin = b"origin payload".repeat(32);
        let mid = b"mid payload".repeat(32);
        let latest = b"latest payload".repeat(32);
        let (dir, merger, region, _origin_path) = merge_fixture(&origin, &mid, &latest);
        let output = dir
            .path()
            .join("Unpack")
            .join("JP")
            .join("win")
            .join("res.bin");

        let first = merger.apply_tier(&region, 1).unwrap();
        assert_eq!(first.merged, 1);
        assert_eq!(std::fs::read(&output).unwrap(), mid);

        write_file(&output, b"corrupted output bytes");

        let stats = merger.apply_tier(&region, 2).unwrap();

        assert_eq!(stats.merged, 1);
        assert_eq!(std::fs::read(&output).unwrap(), latest);
    }

    #[test]
    fn roundtrips_identical_data() {
        let base = b"stella sora resource bundle payload".repeat(64);

        let merged = apply_bsdiff(&base, &patch_of(&base, &base), "p_1_u.same.bin").unwrap();

        assert_eq!(merged, base);
    }

    #[test]
    fn roundtrips_appended_tail() {
        let base = b"original payload".repeat(32);
        let mut target = base.clone();
        target.extend_from_slice(b"brand new tail bytes");

        let merged = apply_bsdiff(&base, &patch_of(&base, &target), "p_2_u.tail.bin").unwrap();

        assert_eq!(merged, target);
    }

    #[test]
    fn roundtrips_inserted_middle() {
        let base: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        let mut target = base[..2000].to_vec();
        target.extend_from_slice(b"INSERTED-BLOCK-IN-THE-MIDDLE");
        target.extend_from_slice(&base[2000..]);

        let merged = apply_bsdiff(&base, &patch_of(&base, &target), "p_3_u.mid.bin").unwrap();

        assert_eq!(merged, target);
    }

    #[test]
    fn roundtrips_shrunk_output() {
        let base = b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".repeat(128);
        let target = b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".repeat(4);

        let merged = apply_bsdiff(&base, &patch_of(&base, &target), "p_4_u.shrink.bin").unwrap();

        assert_eq!(merged, target);
    }

    #[test]
    fn roundtrips_empty_to_payload() {
        let target = b"grown from nothing".repeat(16);

        let merged = apply_bsdiff(b"", &patch_of(b"", &target), "p_5_u.grow.bin").unwrap();

        assert_eq!(merged, target);
    }

    #[test]
    fn roundtrips_payload_to_empty() {
        let base = b"shrinks to nothing".repeat(16);

        let merged = apply_bsdiff(&base, &patch_of(&base, b""), "p_6_u.vanish.bin").unwrap();

        assert!(merged.is_empty());
    }

    #[test]
    fn roundtrips_large_binary_payload() {
        let base: Vec<u8> = (0..=255u8).cycle().take(3 * 1024 * 1024).collect();
        let mut target = base.clone();
        target[1024..1100].copy_from_slice(&[0xAB; 76]);
        target.extend_from_slice(&base[..512]);

        let merged = apply_bsdiff(&base, &patch_of(&base, &target), "p_7_u.big.bin").unwrap();

        assert_eq!(merged.len(), target.len());
        assert_eq!(merged, target);
    }

    #[test]
    fn rejects_corrupted_patch() {
        let base = b"base payload for corruption test".repeat(8);
        let mut patch = patch_of(&base, &b"totally different target".repeat(8));
        let last = patch.len() - 1;
        patch[last] ^= 0xFF;

        let err = apply_bsdiff(&base, &patch, "p_8_u.broken.bin").unwrap_err();

        assert!(err.to_string().contains("bsdiff apply failed"), "{err}");
    }

    #[test]
    fn rejects_garbage_patch() {
        let err =
            apply_bsdiff(b"anything", b"not a bsdiff patch at all", "p_9_u.junk.bin").unwrap_err();

        assert!(err.to_string().contains("Invalid bsdiff patch"), "{err}");
    }

    #[test]
    fn rejects_empty_patch() {
        let err = apply_bsdiff(b"base", b"", "p_10_u.empty.bin").unwrap_err();

        assert!(err.to_string().contains("Invalid bsdiff patch"), "{err}");
    }

    #[test]
    fn error_message_carries_patch_name() {
        let err = apply_bsdiff(b"base", b"\x00\x01\x02", "p_11_u.named.bin").unwrap_err();

        assert!(err.to_string().contains("p_11_u.named.bin"), "{err}");
    }

    const REAL_PATCH: &[u8] = include_bytes!("../tests/fixtures/p_7_u.icon-d.unity3d");

    #[test]
    fn parses_real_game_patch_header() {
        let patcher = qbsdiff::Bspatch::new(REAL_PATCH)
            .expect("real game patch should be a valid bsdiff stream");

        let target = patcher.hint_target_size();

        assert!(target > 0, "target size should be positive, got {target}");
        assert!(
            target < 512 * 1024 * 1024,
            "target size unreasonably large: {target}"
        );
    }

    #[test]
    fn real_patch_magic_matches_bsdiff40() {
        assert_eq!(&REAL_PATCH[..8], b"BSDIFF40");
        assert!(
            REAL_PATCH.len() > 32,
            "patch should carry a header plus blocks"
        );
    }
}
