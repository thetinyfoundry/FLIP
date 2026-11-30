use crate::core::evidence;
use crate::core::flip_settings::{FlipRecipe, FlipSettings, RecentConversion};
use crate::core::format_category::FormatCategory;
use crate::core::format_registry::FormatRegistry;
use crate::core::output_path_allocator::{CommitStatus, ConversionBatch};
use crate::core::policy;
use crate::core::settings_store::SettingsStore;
use crate::engines::bootstrap::{build_default_engines, build_default_quick_tools};
use crate::routing::traits::{
    ConversionEngine, ConversionRequest, EngineError, QuickTool, QuickToolDefinition,
    QuickToolRequest,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedRoute {
    pub from_ext: String,
    pub to_ext: String,
    pub hops: Vec<RouteHop>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteHop {
    pub from_ext: String,
    pub to_ext: String,
    pub engine_name: String,
    pub priority: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelFormatOption {
    pub extension: String,
    pub short_label: String,
    pub display_name: String,
    pub category: String,
    pub is_favorite: bool,
    pub is_last_used: bool,
    pub hop_count: usize,
    pub engine_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionGroupPlan {
    pub extension: String,
    pub count: usize,
    pub files: Vec<String>,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WheelPlan {
    pub files: Vec<String>,
    pub primary_source_ext: String,
    pub format_options: Vec<WheelFormatOption>,
    pub quick_tools: Vec<QuickToolDefinition>,
    pub extension_groups: Vec<ExtensionGroupPlan>,
    pub diagnostic_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileConversionReport {
    pub source_path: String,
    pub target_extension: String,
    pub output_paths: Vec<String>,
    pub trashed_original_path: Option<String>,
    pub status: String,
    pub source_bytes: u64,
    pub output_bytes: u64,
    pub duration_ms: u64,
    pub route_summary: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchConversionResult {
    pub total_files: usize,
    pub succeeded_files: usize,
    pub skipped_files: usize,
    pub failed_files: usize,
    pub output_paths: Vec<String>,
    pub trashed_pairs: Vec<(String, String)>,
    pub reports: Vec<FileConversionReport>,
    pub summary_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgressEvent {
    pub current_index: usize,
    pub total_files: usize,
    pub current_file: String,
    pub percent: u8,
    pub stage: String,
}

pub struct RoutePlanner {
    engines: Vec<Arc<dyn ConversionEngine>>,
    quick_tools: Vec<Arc<dyn QuickTool>>,
}

impl Default for RoutePlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl RoutePlanner {
    pub fn new() -> Self {
        Self {
            engines: build_default_engines(),
            quick_tools: build_default_quick_tools(),
        }
    }

    pub fn engines(&self) -> &[Arc<dyn ConversionEngine>] {
        &self.engines
    }

    pub fn quick_tools(&self) -> &[Arc<dyn QuickTool>] {
        &self.quick_tools
    }

    pub fn find_route(
        &self,
        from_ext: &str,
        to_ext: &str,
        settings: &FlipSettings,
    ) -> Option<PlannedRoute> {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        if from.is_empty() || to.is_empty() || from == to {
            return None;
        }

        // Fast 1-hop direct check first (engines are sorted by priority ascending)
        let mut best_direct: Option<PlannedRoute> = None;
        for engine in &self.engines {
            if engine.can_convert(&from, &to, settings) {
                let candidate = PlannedRoute {
                    from_ext: from.clone(),
                    to_ext: to.clone(),
                    hops: vec![RouteHop {
                        from_ext: from.clone(),
                        to_ext: to.clone(),
                        engine_name: engine.name().to_string(),
                        priority: engine.priority(),
                    }],
                };
                best_direct = Some(candidate);
                break;
            }
        }
        if best_direct.is_some() {
            return best_direct;
        }

        // Bounded BFS up to 3 hops respecting domain isolation
        let mut best_by_node: HashMap<String, (usize, i32, Vec<RouteHop>)> = HashMap::new();
        let mut queue: VecDeque<(String, Vec<RouteHop>, i32)> = VecDeque::new();
        queue.push_back((from.clone(), Vec::new(), 0));
        best_by_node.insert(from.clone(), (0, 0, Vec::new()));

        let mut best_goal: Option<(usize, i32, Vec<RouteHop>)> = None;

        while let Some((cur, path, total_prio)) = queue.pop_front() {
            if path.len() >= 3 {
                continue;
            }
            if let Some((goal_hops, goal_prio, _)) = &best_goal {
                if path.len() > *goal_hops || (path.len() == *goal_hops && total_prio >= *goal_prio) {
                    continue;
                }
            }

            // Collect lowest-priority engine for each reachable neighbor of `cur`
            let mut next_edges: HashMap<String, (&Arc<dyn ConversionEngine>, i32)> = HashMap::new();
            for engine in &self.engines {
                if !engine.is_available(settings) {
                    continue;
                }
                if !engine.supported_inputs().contains(&cur.as_str()) {
                    continue;
                }
                for &out in engine.supported_outputs() {
                    if out == cur || !engine.can_convert(&cur, out, settings) {
                        continue;
                    }
                    if out != to && !is_valid_bridge_node(&from, &cur, out, &to) {
                        continue;
                    }
                    let prio = engine.priority();
                    match next_edges.get(out) {
                        Some(&(_, prev_p)) if prev_p <= prio => {}
                        _ => {
                            next_edges.insert(out.to_string(), (engine, prio));
                        }
                    }
                }
            }

            for (next, (engine, edge_prio)) in next_edges {
                if path.iter().any(|h| h.from_ext == next || h.to_ext == next) || next == from {
                    continue;
                }
                let mut next_path = path.clone();
                next_path.push(RouteHop {
                    from_ext: cur.clone(),
                    to_ext: next.clone(),
                    engine_name: engine.name().to_string(),
                    priority: edge_prio,
                });
                let next_prio = total_prio + edge_prio;
                let hop_count = next_path.len();

                if next == to {
                    let better = match &best_goal {
                        None => true,
                        Some((gh, gp, _)) => hop_count < *gh || (hop_count == *gh && next_prio < *gp),
                    };
                    if better {
                        best_goal = Some((hop_count, next_prio, next_path));
                    }
                    continue;
                }

                let dominated = match best_by_node.get(&next) {
                    None => false,
                    Some((bh, bp, _)) => hop_count > *bh || (hop_count == *bh && next_prio >= *bp),
                };
                if !dominated && hop_count < 3 {
                    best_by_node.insert(next.clone(), (hop_count, next_prio, next_path.clone()));
                    queue.push_back((next, next_path, next_prio));
                }
            }
        }

        best_goal.map(|(_, _, hops)| PlannedRoute {
            from_ext: from,
            to_ext: to,
            hops,
        })
    }

    fn outgoing_edges_for<'c>(
        &self,
        cur: &str,
        engine_avail: &[bool],
        settings: &FlipSettings,
        edge_cache: &'c mut HashMap<String, Vec<(String, String, i32)>>,
    ) -> &'c [(String, String, i32)] {
        if !edge_cache.contains_key(cur) {
            let mut best_by_out: HashMap<String, (String, i32)> = HashMap::new();
            for (idx, engine) in self.engines.iter().enumerate() {
                if !engine_avail[idx] {
                    continue;
                }
                if !engine.supported_inputs().contains(&cur) {
                    continue;
                }
                let prio = engine.priority();
                for &out in engine.supported_outputs() {
                    if out == cur || !engine.can_convert(cur, out, settings) {
                        continue;
                    }
                    match best_by_out.get(out) {
                        Some(&(_, prev_p)) if prev_p <= prio => {}
                        _ => {
                            best_by_out.insert(out.to_string(), (engine.name().to_string(), prio));
                        }
                    }
                }
            }
            let mut edges: Vec<(String, String, i32)> = best_by_out
                .into_iter()
                .map(|(out, (ename, prio))| (out, ename, prio))
                .collect();
            edges.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
            edge_cache.insert(cur.to_string(), edges);
        }
        edge_cache.get(cur).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn reachable_targets_for(&self, from_ext: &str, settings: &FlipSettings) -> Vec<PlannedRoute> {
        let from = FormatRegistry::canonical_extension(from_ext);
        if from.is_empty() {
            return Vec::new();
        }

        let engine_avail: Vec<bool> = self
            .engines
            .iter()
            .map(|e| e.is_available(settings))
            .collect();
        let mut edge_cache: HashMap<String, Vec<(String, String, i32)>> = HashMap::new();

        // Single-source bounded BFS up to 3 hops across all reachable targets in one pass.
        // Matches `find_route(&from, to, settings)` semantics identically without repeating BFS per format.
        let mut best_routes: HashMap<String, (usize, i32, Vec<RouteHop>)> = HashMap::new();
        let mut best_bridge: HashMap<String, (usize, i32)> = HashMap::new();
        best_bridge.insert(from.clone(), (0, 0));

        // Collect 1-hop direct routes first (engines are sorted by priority ascending)
        let mut frontier: Vec<(String, Vec<RouteHop>, i32)> = Vec::new();
        let mut direct_edges: Vec<(String, String, i32)> = Vec::new();
        {
            let mut seen_direct: HashMap<String, (String, i32)> = HashMap::new();
            for engine in &self.engines {
                if !engine.supported_inputs().iter().any(|&i| i == from) {
                    continue;
                }
                let prio = engine.priority();
                for &out in engine.supported_outputs() {
                    if out == from || seen_direct.contains_key(out) {
                        continue;
                    }
                    if engine.can_convert(&from, out, settings) {
                        seen_direct.insert(out.to_string(), (engine.name().to_string(), prio));
                    }
                }
            }
            for (out, (ename, prio)) in seen_direct {
                direct_edges.push((out, ename, prio));
            }
            direct_edges.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        }

        let from_cat = category_of(&from);
        let doc_from_group = matches!(
            from_cat,
            Some(
                FormatCategory::DocumentAndEmail
                    | FormatCategory::EbookAndComic
                    | FormatCategory::TextAndMarkup
                    | FormatCategory::Presentation
                    | FormatCategory::Pdf
            )
        );

        for (out, ename, prio) in direct_edges {
            let hops = vec![RouteHop {
                from_ext: from.clone(),
                to_ext: out.clone(),
                engine_name: ename,
                priority: prio,
            }];
            best_routes.insert(out.clone(), (1, prio, hops.clone()));
            if is_valid_bridge_node_general(from_cat, category_of(&out)) {
                best_bridge.insert(out.clone(), (1, prio));
                frontier.push((out, hops, prio));
            }
        }

        // Depth 1 -> 2 and Depth 2 -> 3
        for depth in 1..3 {
            if frontier.is_empty() {
                break;
            }
            let mut next_frontier_map: HashMap<String, (i32, Vec<RouteHop>)> = HashMap::new();
            for (cur, path, total_prio) in frontier {
                let edges = self
                    .outgoing_edges_for(&cur, &engine_avail, settings, &mut edge_cache)
                    .to_vec();
                for (next, ename, edge_prio) in edges {
                    if next == from || path.iter().any(|h| h.from_ext == next || h.to_ext == next) {
                        continue;
                    }
                    let hop_count = depth + 1;
                    let next_prio = total_prio + edge_prio;

                    let next_cat = category_of(&next);
                    let blocks_doc_audio =
                        doc_from_group && matches!(next_cat, Some(FormatCategory::Audio));
                    if !blocks_doc_audio {
                        let better_goal = match best_routes.get(&next) {
                            None => true,
                            Some((gh, gp, _)) => {
                                hop_count < *gh || (hop_count == *gh && next_prio < *gp)
                            }
                        };
                        if better_goal {
                            let mut goal_path = path.clone();
                            goal_path.push(RouteHop {
                                from_ext: cur.clone(),
                                to_ext: next.clone(),
                                engine_name: ename.clone(),
                                priority: edge_prio,
                            });
                            best_routes.insert(next.clone(), (hop_count, next_prio, goal_path));
                        }
                    }

                    if hop_count < 3 && is_valid_bridge_node_general(from_cat, next_cat) {
                        let dominated = match best_bridge.get(&next) {
                            None => false,
                            Some((bh, bp)) => {
                                hop_count > *bh || (hop_count == *bh && next_prio >= *bp)
                            }
                        };
                        if !dominated {
                            best_bridge.insert(next.clone(), (hop_count, next_prio));
                            let mut next_path = path.clone();
                            next_path.push(RouteHop {
                                from_ext: cur.clone(),
                                to_ext: next.clone(),
                                engine_name: ename,
                                priority: edge_prio,
                            });
                            let replace_frontier = match next_frontier_map.get(&next) {
                                None => true,
                                Some((fp, _)) => next_prio < *fp,
                            };
                            if replace_frontier {
                                next_frontier_map.insert(next, (next_prio, next_path));
                            }
                        }
                    }
                }
            }
            frontier = next_frontier_map
                .into_iter()
                .map(|(node, (prio, path))| (node, path, prio))
                .collect();
            frontier.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        }

        let mut out = Vec::new();
        let mut seen_targets = HashSet::new();
        for def in FormatRegistry::all() {
            let raw_tgt = def.normalized_extension();
            if !def.is_output_supported || raw_tgt == from {
                continue;
            }
            let canon_tgt = FormatRegistry::canonical_extension(raw_tgt);
            if canon_tgt == from || !seen_targets.insert(canon_tgt.clone()) {
                continue;
            }
            if let Some((_, _, hops)) = best_routes.remove(&canon_tgt) {
                out.push(PlannedRoute {
                    from_ext: from.clone(),
                    to_ext: canon_tgt,
                    hops,
                });
            }
        }
        out
    }

    pub fn plan_wheel_formats(&self, files: &[PathBuf], settings: &FlipSettings) -> WheelPlan {
        let file_strings: Vec<String> = files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if files.is_empty() {
            return WheelPlan {
                files: Vec::new(),
                primary_source_ext: String::new(),
                format_options: Vec::new(),
                quick_tools: Vec::new(),
                extension_groups: Vec::new(),
                diagnostic_message: "No files selected".to_string(),
            };
        }

        let mut source_cats = HashSet::new();
        let mut unlocked_fields = crate::core::format_category::SpecialistField::NONE;
        let mut exts = Vec::with_capacity(files.len());
        let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for p in files {
            let ext = policy::ext_lower(p);
            if let Some(def) = FormatRegistry::find(&ext) {
                source_cats.insert(def.category);
                unlocked_fields = unlocked_fields.union(def.field);
            }
            grouped
                .entry(ext.clone())
                .or_default()
                .push(p.to_string_lossy().into_owned());
            exts.push(ext);
        }

        let primary_source_ext = exts.first().cloned().unwrap_or_default();
        let unique_exts: Vec<String> = grouped.keys().cloned().collect();

        // Compute routes per unique source extension once and reuse for both target intersection and extension groups
        let mut route_maps: Vec<HashMap<String, PlannedRoute>> = Vec::with_capacity(unique_exts.len());
        let mut group_targets_by_ext: HashMap<String, Vec<String>> = HashMap::with_capacity(unique_exts.len());
        for ext in &unique_exts {
            let routes = self.reachable_targets_for(ext, settings);
            let mut seen_group_targets = HashSet::new();
            let mut ordered_targets = Vec::with_capacity(12);
            for r in &routes {
                if seen_group_targets.insert(r.to_ext.clone()) {
                    ordered_targets.push(r.to_ext.clone());
                    if ordered_targets.len() >= 12 {
                        break;
                    }
                }
            }
            group_targets_by_ext.insert(ext.clone(), ordered_targets);
            let map: HashMap<String, PlannedRoute> = routes
                .into_iter()
                .map(|r| (r.to_ext.clone(), r))
                .collect();
            route_maps.push(map);
        }

        let mut common_targets: Vec<String> = Vec::new();
        if let Some(first_map) = route_maps.first() {
            for target_ext in first_map.keys() {
                if route_maps.iter().all(|m| m.contains_key(target_ext)) {
                    common_targets.push(target_ext.clone());
                }
            }
        }

        let user_fields = settings.enabled_specialist_mask();
        let hidden_set: HashSet<String> = settings.hidden_formats.iter().cloned().collect();
        let fav_set: HashSet<String> = settings.favorite_formats.iter().cloned().collect();
        let last_used_ext = settings
            .last_successful_target_by_source_ext
            .get(&primary_source_ext)
            .cloned();

        let mut options: Vec<WheelFormatOption> = common_targets
            .into_iter()
            .filter(|t| !hidden_set.contains(t))
            .filter(|t| {
                FormatRegistry::find(t).is_some_and(|def| {
                    FormatRegistry::is_visible_in_wheel_for_source(
                        def,
                        settings.wheel_max_grade,
                        user_fields,
                        &source_cats,
                        unlocked_fields,
                    )
                })
            })
            .filter_map(|t| {
                let def = FormatRegistry::find(&t)?;
                let route = route_maps.first()?.get(&t)?;
                let is_last = last_used_ext.as_deref() == Some(t.as_str());
                let is_fav = fav_set.contains(&t);
                let eng = route
                    .hops
                    .iter()
                    .map(|h| h.engine_name.as_str())
                    .collect::<Vec<_>>()
                    .join(" → ");
                Some(WheelFormatOption {
                    extension: t.clone(),
                    short_label: FormatRegistry::get_wheel_short_label(&t),
                    display_name: def.display_name.to_string(),
                    category: def.category.as_str().to_string(),
                    is_favorite: is_fav,
                    is_last_used: is_last,
                    hop_count: route.hops.len(),
                    engine_summary: eng,
                })
            })
            .collect();

        let sector_rank: HashMap<&str, usize> = settings
            .wheel_sector_order
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i))
            .collect();

        options.sort_by(|a, b| {
            b.is_last_used
                .cmp(&a.is_last_used)
                .then(b.is_favorite.cmp(&a.is_favorite))
                .then(a.hop_count.cmp(&b.hop_count))
                .then_with(|| {
                    let ra = sector_rank.get(a.category.as_str()).copied().unwrap_or(999);
                    let rb = sector_rank.get(b.category.as_str()).copied().unwrap_or(999);
                    ra.cmp(&rb)
                })
                .then(a.extension.cmp(&b.extension))
        });

        // Cap visible wheel targets cleanly at a readable wheel maximum (24) while preserving favorites
        if options.len() > 24 {
            options.truncate(24);
        }

        let quick_tools: Vec<QuickToolDefinition> = self
            .quick_tools
            .iter()
            .filter(|tool| tool.supports(files, settings))
            .map(|tool| tool.definition())
            .collect();

        let extension_groups: Vec<ExtensionGroupPlan> = grouped
            .into_iter()
            .map(|(ext, gfiles)| {
                let targets = group_targets_by_ext.remove(&ext).unwrap_or_default();
                ExtensionGroupPlan {
                    count: gfiles.len(),
                    extension: ext,
                    files: gfiles,
                    targets,
                }
            })
            .collect();

        let diagnostic_message = if options.is_empty() && quick_tools.is_empty() {
            if unique_exts.len() > 1 {
                "Mixed file types have no single shared format; use Batch Groups or Pack ZIP."
                    .to_string()
            } else {
                format!("No compatible conversion target found for .{primary_source_ext}")
            }
        } else {
            String::new()
        };

        WheelPlan {
            files: file_strings,
            primary_source_ext,
            format_options: options,
            quick_tools,
            extension_groups,
            diagnostic_message,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_batch<F>(
        &self,
        raw_files: &[PathBuf],
        target_spec: &str,
        settings: &FlipSettings,
        params: &Value,
        cancel: &Arc<AtomicBool>,
        record_to_store: bool,
        mut progress: F,
    ) -> Result<BatchConversionResult, String>
    where
        F: FnMut(BatchProgressEvent),
    {
        let files = policy::validate_input_files(raw_files)
            .map_err(|e| policy::localized_policy_error(&e))?;
        for f in &files {
            policy::validate_container(f).map_err(|e| policy::localized_policy_error(&e))?;
        }

        let spec = target_spec.trim();
        let tool_id_opt = spec
            .strip_prefix("tool:")
            .or_else(|| {
                self.quick_tools
                    .iter()
                    .find(|t| t.definition().id.eq_ignore_ascii_case(spec))
                    .map(|_t| spec)
            })
            .map(str::to_ascii_lowercase);

        let mut batch = ConversionBatch::new(settings.clone(), files.len() > 1);
        let total = files.len();

        if let Some(tool_id) = tool_id_opt {
            return self.execute_quick_tool_batch(
                &files,
                &tool_id,
                &mut batch,
                params,
                cancel,
                record_to_store,
                &mut progress,
            );
        }

        let target_ext = FormatRegistry::canonical_extension(spec);
        let mut reports = Vec::with_capacity(total);
        let mut succeeded = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;

        for (idx, src) in files.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Conversion cancelled".to_string());
            }
            let file_name = src
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_string();
            progress(BatchProgressEvent {
                current_index: idx + 1,
                total_files: total,
                current_file: file_name.clone(),
                percent: (((idx * 100) / total.max(1)) as u8).min(99),
                stage: format!("Converting {file_name}"),
            });

            let started = Instant::now();
            let src_ext = policy::ext_lower(src);
            let src_bytes = fs::metadata(src).map(|m| m.len()).unwrap_or(0);

            let Some(route) = self.find_route(&src_ext, &target_ext, settings) else {
                failed += 1;
                reports.push(FileConversionReport {
                    source_path: src.to_string_lossy().into_owned(),
                    target_extension: target_ext.clone(),
                    output_paths: Vec::new(),
                    trashed_original_path: None,
                    status: "failed".to_string(),
                    source_bytes: src_bytes,
                    output_bytes: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    route_summary: String::new(),
                    error: Some(format!("No route from .{src_ext} to .{target_ext}")),
                });
                continue;
            };

            let route_summary = route
                .hops
                .iter()
                .map(|h| format!("{}→{} ({})", h.from_ext, h.to_ext, h.engine_name))
                .collect::<Vec<_>>()
                .join(" | ");

            let job = batch.stage_for_source(src)?;
            match self.run_route_in_stage(src, &route, &job, settings, cancel) {
                Ok(outcome) => {
                    match batch.commit_all(
                        &job,
                        &outcome.produced_files,
                        src,
                        &target_ext,
                        outcome.multi_page,
                        outcome.enforce_keep_smaller,
                    ) {
                        Ok(outcomes) => {
                            let mut out_paths = Vec::new();
                            let mut out_bytes = 0u64;
                            let mut trashed = None;
                            let mut all_skipped = true;
                            let mut status_label = "written";

                            for oc in &outcomes {
                                match oc.status {
                                    CommitStatus::Written => {
                                        all_skipped = false;
                                        out_paths.push(oc.output_path.to_string_lossy().into_owned());
                                        out_bytes += oc.output_bytes;
                                        if oc.trashed_original_path.is_some() {
                                            trashed = oc
                                                .trashed_original_path
                                                .as_ref()
                                                .map(|p| p.to_string_lossy().into_owned());
                                        }
                                    }
                                    CommitStatus::SkippedConflict => {
                                        status_label = "skipped_conflict";
                                    }
                                    CommitStatus::SkippedNotSmaller => {
                                        status_label = "skipped_smaller";
                                    }
                                }
                            }
                            if all_skipped {
                                skipped += 1;
                            } else {
                                succeeded += 1;
                                if record_to_store {
                                    let _ = SettingsStore::current().record_conversion(RecentConversion {
                                        id: Uuid::new_v4().to_string(),
                                        timestamp_utc: Utc::now().to_rfc3339(),
                                        source_path: src.to_string_lossy().into_owned(),
                                        source_extension: src_ext.clone(),
                                        target_extension: target_ext.clone(),
                                        output_path: out_paths.first().cloned().unwrap_or_default(),
                                        output_paths: out_paths.clone(),
                                        source_bytes: src_bytes,
                                        output_bytes: out_bytes,
                                        duration_ms: started.elapsed().as_millis() as u64,
                                        engine_name: outcome.engine_name.clone(),
                                        route_summary: route_summary.clone(),
                                        succeeded: true,
                                        error_message: None,
                                        trashed_original_path: trashed.clone(),
                                    });
                                }
                            }
                            reports.push(FileConversionReport {
                                source_path: src.to_string_lossy().into_owned(),
                                target_extension: target_ext.clone(),
                                output_paths: out_paths,
                                trashed_original_path: trashed,
                                status: status_label.to_string(),
                                source_bytes: src_bytes,
                                output_bytes: out_bytes,
                                duration_ms: started.elapsed().as_millis() as u64,
                                route_summary,
                                error: None,
                            });
                        }
                        Err(err) => {
                            failed += 1;
                            reports.push(FileConversionReport {
                                source_path: src.to_string_lossy().into_owned(),
                                target_extension: target_ext.clone(),
                                output_paths: Vec::new(),
                                trashed_original_path: None,
                                status: "failed".to_string(),
                                source_bytes: src_bytes,
                                output_bytes: 0,
                                duration_ms: started.elapsed().as_millis() as u64,
                                route_summary,
                                error: Some(err),
                            });
                        }
                    }
                }
                Err(err) => {
                    failed += 1;
                    reports.push(FileConversionReport {
                        source_path: src.to_string_lossy().into_owned(),
                        target_extension: target_ext.clone(),
                        output_paths: Vec::new(),
                        trashed_original_path: None,
                        status: "failed".to_string(),
                        source_bytes: src_bytes,
                        output_bytes: 0,
                        duration_ms: started.elapsed().as_millis() as u64,
                        route_summary,
                        error: Some(err.to_string()),
                    });
                }
            }
            job.cleanup();
        }

        progress(BatchProgressEvent {
            current_index: total,
            total_files: total,
            current_file: String::new(),
            percent: 100,
            stage: "Completed".to_string(),
        });

        let summary_message = format!(
            "{succeeded} converted, {skipped} skipped, {failed} failed"
        );
        evidence::log(
            "batch.completed",
            Some(json!({
                "target": target_ext,
                "total": total,
                "succeeded": succeeded,
                "skipped": skipped,
                "failed": failed
            })),
        );

        Ok(BatchConversionResult {
            total_files: total,
            succeeded_files: succeeded,
            skipped_files: skipped,
            failed_files: failed,
            output_paths: batch
                .committed_outputs
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            trashed_pairs: batch
                .trashed_originals
                .iter()
                .map(|(a, b)| (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()))
                .collect(),
            reports,
            summary_message,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_quick_tool_batch<F>(
        &self,
        files: &[PathBuf],
        tool_id: &str,
        batch: &mut ConversionBatch,
        params: &Value,
        cancel: &Arc<AtomicBool>,
        record_to_store: bool,
        progress: &mut F,
    ) -> Result<BatchConversionResult, String>
    where
        F: FnMut(BatchProgressEvent),
    {
        let tool = self
            .quick_tools
            .iter()
            .find(|t| t.definition().id.eq_ignore_ascii_case(tool_id))
            .ok_or_else(|| format!("Unknown quick tool `{tool_id}`"))?;

        if !tool.supports(files, &batch.settings) {
            return Err(format!(
                "Quick tool `{tool_id}` does not support the selected file types."
            ));
        }

        progress(BatchProgressEvent {
            current_index: 1,
            total_files: files.len(),
            current_file: files[0]
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string(),
            percent: 20,
            stage: tool.definition().name_en,
        });

        let started = Instant::now();
        let job = batch.stage_for_source(&files[0])?;
        let res = tool
            .execute(&QuickToolRequest {
                files,
                staged_dir: job.dir(),
                settings: &batch.settings,
                params,
                cancel,
                job: Some(&job),
            })
            .map_err(|e| e.to_string())?;

        let mut reports = Vec::new();
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for (src_idx, produced) in &res.outputs_per_source {
            let src = &files[*src_idx];
            let src_ext = policy::ext_lower(src);
            let src_bytes = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            match batch.commit_all(
                &job,
                produced,
                src,
                &res.target_ext,
                produced.len() > 1,
                res.enforce_keep_smaller,
            ) {
                Ok(outcomes) => {
                    let outs: Vec<String> = outcomes
                        .iter()
                        .filter(|o| o.status == CommitStatus::Written)
                        .map(|o| o.output_path.to_string_lossy().into_owned())
                        .collect();
                    let out_bytes: u64 = outcomes.iter().map(|o| o.output_bytes).sum();
                    if !outs.is_empty() {
                        succeeded += 1;
                        if record_to_store {
                            let _ = SettingsStore::current().record_conversion(RecentConversion {
                                id: Uuid::new_v4().to_string(),
                                timestamp_utc: Utc::now().to_rfc3339(),
                                source_path: src.to_string_lossy().into_owned(),
                                source_extension: src_ext,
                                target_extension: format!("tool:{tool_id}"),
                                output_path: outs[0].clone(),
                                output_paths: outs.clone(),
                                source_bytes: src_bytes,
                                output_bytes: out_bytes,
                                duration_ms: started.elapsed().as_millis() as u64,
                                engine_name: format!("QuickTool:{tool_id}"),
                                route_summary: tool.definition().name_en,
                                succeeded: true,
                                error_message: None,
                                trashed_original_path: None,
                            });
                        }
                    }
                    reports.push(FileConversionReport {
                        source_path: src.to_string_lossy().into_owned(),
                        target_extension: res.target_ext.clone(),
                        output_paths: outs,
                        trashed_original_path: None,
                        status: "written".to_string(),
                        source_bytes: src_bytes,
                        output_bytes: out_bytes,
                        duration_ms: started.elapsed().as_millis() as u64,
                        route_summary: tool.definition().name_en,
                        error: None,
                    });
                }
                Err(err) => {
                    failed += 1;
                    reports.push(FileConversionReport {
                        source_path: src.to_string_lossy().into_owned(),
                        target_extension: res.target_ext.clone(),
                        output_paths: Vec::new(),
                        trashed_original_path: None,
                        status: "failed".to_string(),
                        source_bytes: src_bytes,
                        output_bytes: 0,
                        duration_ms: started.elapsed().as_millis() as u64,
                        route_summary: tool.definition().name_en,
                        error: Some(err),
                    });
                }
            }
        }
        job.cleanup();

        progress(BatchProgressEvent {
            current_index: files.len(),
            total_files: files.len(),
            current_file: String::new(),
            percent: 100,
            stage: "Completed".to_string(),
        });

        Ok(BatchConversionResult {
            total_files: files.len(),
            succeeded_files: succeeded,
            skipped_files: 0,
            failed_files: failed,
            output_paths: batch
                .committed_outputs
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            trashed_pairs: batch
                .trashed_originals
                .iter()
                .map(|(a, b)| (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()))
                .collect(),
            reports,
            summary_message: res
                .message
                .unwrap_or_else(|| format!("{} completed ({succeeded} output)", tool.definition().name_en)),
        })
    }

    pub fn execute_recipe<F>(
        &self,
        raw_files: &[PathBuf],
        recipe: &FlipRecipe,
        settings: &FlipSettings,
        cancel: &Arc<AtomicBool>,
        mut progress: F,
    ) -> Result<BatchConversionResult, String>
    where
        F: FnMut(BatchProgressEvent),
    {
        if recipe.steps.is_empty() {
            return Err("Recipe has no conversion steps".to_string());
        }
        if recipe.steps.len() == 1 {
            return self.execute_batch(
                raw_files,
                &recipe.steps[0],
                settings,
                &Value::Null,
                cancel,
                true,
                progress,
            );
        }

        let files = policy::validate_input_files(raw_files)
            .map_err(|e| policy::localized_policy_error(&e))?;
        let mut batch = ConversionBatch::new(settings.clone(), files.len() > 1);
        let mut reports = Vec::with_capacity(files.len());
        let mut succeeded = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;

        for (idx, src) in files.iter().enumerate() {
            let file_started = Instant::now();
            let src_bytes = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            progress(BatchProgressEvent {
                current_index: idx + 1,
                total_files: files.len(),
                current_file: src
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string(),
                percent: ((idx * 100) / files.len().max(1)) as u8,
                stage: format!("Recipe: {}", recipe.name),
            });

            let job = batch.stage_for_source(src)?;
            let mut cur_input = src.clone();
            let mut cur_ext = policy::ext_lower(src);
            let mut final_target_ext = cur_ext.clone();
            let mut final_staged_outputs: Option<Vec<PathBuf>> = None;
            let mut final_multi_page = false;
            let mut step_err: Option<String> = None;

            for step in &recipe.steps {
                final_staged_outputs = None;
                final_multi_page = false;
                if let Some(tool_id) = step.strip_prefix("tool:") {
                    if let Some(tool) = self
                        .quick_tools
                        .iter()
                        .find(|t| t.definition().id.eq_ignore_ascii_case(tool_id))
                    {
                        match tool.execute(&QuickToolRequest {
                            files: std::slice::from_ref(&cur_input),
                            staged_dir: job.dir(),
                            settings,
                            params: &Value::Null,
                            cancel,
                            job: Some(&job),
                        }) {
                            Ok(tr) => {
                                if let Some((_, fs)) = tr.outputs_per_source.first() {
                                    if let Some(first) = fs.first() {
                                        cur_input = first.clone();
                                        cur_ext = FormatRegistry::canonical_extension(&tr.target_ext);
                                        final_target_ext = cur_ext.clone();
                                        if fs.len() > 1 {
                                            final_staged_outputs = Some(fs.clone());
                                            final_multi_page = true;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                step_err = Some(e.to_string());
                                break;
                            }
                        }
                    } else {
                        step_err = Some(format!("Unknown tool `{tool_id}`"));
                        break;
                    }
                } else {
                    let tgt = FormatRegistry::canonical_extension(step);
                    final_target_ext = tgt.clone();
                    if let Some(route) = self.find_route(&cur_ext, &tgt, settings) {
                        match self.run_route_in_stage(&cur_input, &route, &job, settings, cancel) {
                            Ok(oc) => {
                                if let Some(first) = oc.produced_files.first() {
                                    cur_input = first.clone();
                                    cur_ext = tgt;
                                    if oc.produced_files.len() > 1 {
                                        final_multi_page = oc.multi_page;
                                        final_staged_outputs = Some(oc.produced_files);
                                    }
                                }
                            }
                            Err(e) => {
                                step_err = Some(e.to_string());
                                break;
                            }
                        }
                    } else if cur_ext != tgt {
                        step_err = Some(format!("No route from .{cur_ext} to .{tgt}"));
                        break;
                    }
                }
            }

            if let Some(err) = step_err {
                failed += 1;
                reports.push(FileConversionReport {
                    source_path: src.to_string_lossy().into_owned(),
                    target_extension: final_target_ext,
                    output_paths: Vec::new(),
                    trashed_original_path: None,
                    status: "failed".to_string(),
                    source_bytes: src_bytes,
                    output_bytes: 0,
                    duration_ms: file_started.elapsed().as_millis() as u64,
                    route_summary: recipe.steps.join(" → "),
                    error: Some(err),
                });
            } else {
                let to_commit = final_staged_outputs.unwrap_or_else(|| vec![cur_input]);
                match batch.commit_all(&job, &to_commit, src, &final_target_ext, final_multi_page, false) {
                    Ok(outcomes) => {
                        let mut out_paths = Vec::new();
                        let mut out_bytes = 0u64;
                        let mut trashed = None;
                        let mut all_skipped = true;
                        let mut status_label = "written";

                        for oc in &outcomes {
                            match oc.status {
                                CommitStatus::Written => {
                                    all_skipped = false;
                                    out_paths.push(oc.output_path.to_string_lossy().into_owned());
                                    out_bytes += oc.output_bytes;
                                    if oc.trashed_original_path.is_some() {
                                        trashed = oc
                                            .trashed_original_path
                                            .as_ref()
                                            .map(|p| p.to_string_lossy().into_owned());
                                    }
                                }
                                CommitStatus::SkippedConflict => {
                                    status_label = "skipped_conflict";
                                }
                                CommitStatus::SkippedNotSmaller => {
                                    status_label = "skipped_smaller";
                                }
                            }
                        }
                        if all_skipped {
                            skipped += 1;
                        } else {
                            succeeded += 1;
                        }
                        reports.push(FileConversionReport {
                            source_path: src.to_string_lossy().into_owned(),
                            target_extension: final_target_ext,
                            output_paths: out_paths,
                            trashed_original_path: trashed,
                            status: status_label.to_string(),
                            source_bytes: src_bytes,
                            output_bytes: out_bytes,
                            duration_ms: file_started.elapsed().as_millis() as u64,
                            route_summary: recipe.steps.join(" → "),
                            error: None,
                        });
                    }
                    Err(e) => {
                        failed += 1;
                        reports.push(FileConversionReport {
                            source_path: src.to_string_lossy().into_owned(),
                            target_extension: final_target_ext,
                            output_paths: Vec::new(),
                            trashed_original_path: None,
                            status: "failed".to_string(),
                            source_bytes: src_bytes,
                            output_bytes: 0,
                            duration_ms: file_started.elapsed().as_millis() as u64,
                            route_summary: recipe.steps.join(" → "),
                            error: Some(e),
                        });
                    }
                }
            }
            job.cleanup();
        }

        progress(BatchProgressEvent {
            current_index: files.len(),
            total_files: files.len(),
            current_file: String::new(),
            percent: 100,
            stage: "Completed".to_string(),
        });

        Ok(BatchConversionResult {
            total_files: files.len(),
            succeeded_files: succeeded,
            skipped_files: skipped,
            failed_files: failed,
            output_paths: batch
                .committed_outputs
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            trashed_pairs: batch
                .trashed_originals
                .iter()
                .map(|(a, b)| (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()))
                .collect(),
            reports,
            summary_message: format!("Recipe `{}`: {succeeded} ok, {failed} failed", recipe.name),
        })
    }

    fn run_route_in_stage(
        &self,
        source: &Path,
        route: &PlannedRoute,
        job: &crate::core::output_path_allocator::StagedJob,
        settings: &FlipSettings,
        cancel: &Arc<AtomicBool>,
    ) -> Result<crate::routing::traits::ConversionOutcome, EngineError> {
        let mut current_input = source.to_path_buf();
        let hop_total = route.hops.len();

        for (i, hop) in route.hops.iter().enumerate() {
            let engine = self
                .engines
                .iter()
                .find(|e| e.name() == hop.engine_name)
                .ok_or_else(|| EngineError::Unsupported(format!("Missing engine {}", hop.engine_name)))?;

            let is_last = i + 1 == hop_total;
            let staged_target = job.staged_path(&format!("hop{i}.{}", hop.to_ext));
            let outcome = engine.convert(&ConversionRequest {
                source_path: &current_input,
                source_ext: hop.from_ext.clone(),
                target_ext: hop.to_ext.clone(),
                staged_output: &staged_target,
                staged_dir: job.dir(),
                settings,
                cancel,
                is_intermediate_hop: !is_last,
            })?;

            if is_last {
                return Ok(outcome);
            }
            current_input = outcome
                .produced_files
                .into_iter()
                .next()
                .ok_or_else(|| EngineError::ConversionFailed("Intermediate hop produced no file".into()))?;
        }

        Err(EngineError::Unsupported("Empty route".into()))
    }
}

fn category_of(ext: &str) -> Option<FormatCategory> {
    FormatRegistry::find(ext).map(|d| d.category)
}

fn is_valid_bridge_node_general(
    from_cat: Option<FormatCategory>,
    mid_cat: Option<FormatCategory>,
) -> bool {
    let Some(from_cat) = from_cat else { return false };
    let Some(mid_cat) = mid_cat else { return false };

    if matches!(
        mid_cat,
        FormatCategory::ArchiveAndDisk | FormatCategory::Font | FormatCategory::Hwp
    ) {
        return false;
    }

    match from_cat {
        FormatCategory::Audio => mid_cat == FormatCategory::Audio,
        FormatCategory::Video => matches!(mid_cat, FormatCategory::Video | FormatCategory::Audio),
        FormatCategory::RasterAndRaw => {
            matches!(
                mid_cat,
                FormatCategory::RasterAndRaw | FormatCategory::Pdf | FormatCategory::DocumentAndEmail
            )
        }
        FormatCategory::Vector => matches!(
            mid_cat,
            FormatCategory::Vector | FormatCategory::RasterAndRaw | FormatCategory::Pdf
        ),
        FormatCategory::Model3D | FormatCategory::Cad => matches!(
            mid_cat,
            FormatCategory::Model3D
                | FormatCategory::Cad
                | FormatCategory::Vector
                | FormatCategory::RasterAndRaw
                | FormatCategory::Pdf
        ),
        FormatCategory::Geospatial => mid_cat == FormatCategory::Geospatial,
        FormatCategory::DataAndConfig => matches!(
            mid_cat,
            FormatCategory::DataAndConfig
                | FormatCategory::Spreadsheet
                | FormatCategory::TextAndMarkup
                | FormatCategory::DocumentAndEmail
                | FormatCategory::Pdf
        ),
        FormatCategory::Spreadsheet => matches!(
            mid_cat,
            FormatCategory::Spreadsheet
                | FormatCategory::DataAndConfig
                | FormatCategory::TextAndMarkup
                | FormatCategory::DocumentAndEmail
                | FormatCategory::Pdf
        ),
        FormatCategory::DocumentAndEmail
        | FormatCategory::EbookAndComic
        | FormatCategory::TextAndMarkup
        | FormatCategory::Presentation
        | FormatCategory::Pdf => {
            matches!(
                mid_cat,
                FormatCategory::DocumentAndEmail
                    | FormatCategory::TextAndMarkup
                    | FormatCategory::EbookAndComic
                    | FormatCategory::Pdf
                    | FormatCategory::RasterAndRaw
            )
        }
        FormatCategory::Subtitle => matches!(
            mid_cat,
            FormatCategory::Subtitle | FormatCategory::TextAndMarkup
        ),
        _ => from_cat == mid_cat,
    }
}

/// Port of `RoutePlanner.cs` domain isolation guard: forbids nonsensical cross-domain intermediate bridges
/// (e.g., never pass through Archives for non-archive conversion, never bridge Audio through Image, etc.).
fn is_valid_bridge_node(from_ext: &str, _cur_ext: &str, mid_ext: &str, to_ext: &str) -> bool {
    let from_cat = category_of(from_ext);
    let mid_cat = category_of(mid_ext);
    let Some(to_cat) = category_of(to_ext) else { return false };
    if !is_valid_bridge_node_general(from_cat, mid_cat) {
        return false;
    }
    if matches!(
        from_cat,
        Some(
            FormatCategory::DocumentAndEmail
                | FormatCategory::EbookAndComic
                | FormatCategory::TextAndMarkup
                | FormatCategory::Presentation
                | FormatCategory::Pdf
        )
    ) && to_cat == FormatCategory::Audio
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn resolves_direct_and_multihop_routes_and_blocks_nonsense_bridges() {
        let planner = RoutePlanner::new();
        let settings = FlipSettings::default();

        // Direct 1-hop JSON -> YAML
        let r1 = planner.find_route("json", "yaml", &settings).unwrap();
        assert_eq!(r1.hops.len(), 1);

        // Multi-hop JSON -> PDF via HTML/Spreadsheet or Data->Markup->Document? Wait:
        // let's check CSV -> HTML -> PDF or MD -> HTML -> PDF or XLSX -> HTML -> PDF
        let r_md_pdf = planner.find_route("md", "pdf", &settings).unwrap();
        assert!(!r_md_pdf.hops.is_empty());

        // PNG -> PDFA via PDF (2-hop) or direct
        let r_png_pdfa = planner.find_route("png", "pdfa", &settings).unwrap();
        assert!(r_png_pdfa.hops.len() <= 2);

        // Domain isolation: audio NEVER routes to 3D mesh or spreadsheet
        assert!(planner.find_route("mp3", "stl", &settings).is_none());
        assert!(planner.find_route("json", "wav", &settings).is_none());
    }

    #[test]
    fn plans_wheel_and_executes_batch_and_recipe() {
        let dir = tempdir().unwrap();
        let json_path = dir.path().join("items.json");
        fs::write(&json_path, r#"[{"id":1,"name":"A"}]"#).unwrap();

        let planner = RoutePlanner::new();
        let settings = FlipSettings::default();
        let plan = planner.plan_wheel_formats(std::slice::from_ref(&json_path), &settings);
        assert!(plan.format_options.iter().any(|o| o.extension == "yaml"));
        assert!(plan.format_options.iter().any(|o| o.extension == "csv"));
        assert!(plan.quick_tools.iter().any(|t| t.id == "pack_zip"));

        let cancel = Arc::new(AtomicBool::new(false));
        let res = planner
            .execute_batch(&[json_path], "yaml", &settings, &Value::Null, &cancel, false, |_| {})
            .unwrap();
        assert_eq!(res.succeeded_files, 1);
        assert!(PathBuf::from(&res.output_paths[0]).is_file());
    }

    #[test]
    fn single_source_reachable_targets_matches_find_route_for_all_core_sources() {
        let planner = RoutePlanner::new();
        let settings = FlipSettings::default();
        let sources = [
            "png", "svg", "pdf", "md", "docx", "xlsx", "json", "mp3", "mp4", "stl", "zip",
            "epub", "srt",
        ];

        let mut single_source_total = std::time::Duration::ZERO;
        let mut find_route_total = std::time::Duration::ZERO;

        for src in sources {
            let t_ss = std::time::Instant::now();
            let batch = planner.reachable_targets_for(src, &settings);
            single_source_total += t_ss.elapsed();

            let mut seen = HashSet::new();
            let batch_map: HashMap<String, (usize, i32)> = batch
                .iter()
                .map(|r| {
                    assert!(seen.insert(r.to_ext.clone()), "Duplicate canonical target {}", r.to_ext);
                    let prio: i32 = r.hops.iter().map(|h| h.priority).sum();
                    (r.to_ext.clone(), (r.hops.len(), prio))
                })
                .collect();

            let from = FormatRegistry::canonical_extension(src);
            for def in FormatRegistry::all() {
                let tgt = def.normalized_extension();
                if !def.is_output_supported || tgt == from {
                    continue;
                }
                let canon_tgt = FormatRegistry::canonical_extension(tgt);
                let t_fr = std::time::Instant::now();
                let expected = planner.find_route(&from, tgt, &settings);
                find_route_total += t_fr.elapsed();
                match (expected, batch_map.get(&canon_tgt)) {
                    (None, None) => {}
                    (Some(exp), Some(&(bhops, bprio))) => {
                        let eprio: i32 = exp.hops.iter().map(|h| h.priority).sum();
                        assert_eq!(
                            (exp.hops.len(), eprio),
                            (bhops, bprio),
                            "Mismatch for route {from} -> {tgt}: find_route=({}, {eprio}) vs single_source=({bhops}, {bprio})",
                            exp.hops.len()
                        );
                    }
                    (exp, got) => panic!(
                        "Reachability mismatch for {from} -> {tgt}: find_route={:?}, single_source={:?}",
                        exp.map(|r| r.hops),
                        got
                    ),
                }
            }
        }
        eprintln!(
            "Route sweep ({} sources): single_source={:.2} ms vs find_route={:.2} ms",
            sources.len(),
            single_source_total.as_secs_f64() * 1000.0,
            find_route_total.as_secs_f64() * 1000.0
        );

        let mixed = [
            PathBuf::from("a.png"),
            PathBuf::from("b.pdf"),
            PathBuf::from("c.docx"),
        ];
        let plan = planner.plan_wheel_formats(&mixed, &settings);
        assert_eq!(plan.extension_groups.len(), 3);
        for grp in &plan.extension_groups {
            let mut uniq = HashSet::new();
            for tgt in &grp.targets {
                assert!(uniq.insert(tgt.clone()), "Duplicate group target {tgt}");
            }
        }
    }
}
