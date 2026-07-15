//! Chunk assembly + depth-aware path materialization
//! (`docs/reference/bundling.md`: chunk assembly, tree-shaking, the loader).
//!
//! Each chunk's per-module emitted JS is concatenated in topo+lex order, with:
//! tree-shaken declarations dropped; per-module `import`/`export` lines removed
//! and re-derived at chunk scope; every surviving specifier rewritten to resolve
//! from the chunk file's *actual* location in `dist/` (this closes the S2 Batch D
//! root-relative deferral). Std modules are the copied runtime — emitted once
//! under `dist/std/` (with their companions) and shared by relative reference.
//! The entry chunk additionally gets the manifest-init glue and its `import(P)`
//! sites rewritten to the hashed async-chunk URL.

use std::collections::{BTreeMap, BTreeSet};

use devtype_base::{Diagnostic, ErrCode, Span};
use devtype_check::Analysis;
use devtype_codegen::ProjectRefs;

use crate::graph::{Chunk, ChunkKind, ChunkPlan};
use crate::jsmod::{segment, Segment};
use crate::loader::RUNTIME_JS;

/// Everything the build writes plus the per-chunk facts the manifest needs.
pub struct Assembled {
    /// Path within `outDir` → file bytes.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Per chunk (by `plan.chunks` index).
    pub chunk_files: Vec<ChunkFileInfo>,
    /// Deployed std module dotted paths (reporting).
    pub std_modules: Vec<String>,
    /// Whether the loader (`runtime.js`) was emitted.
    pub emitted_runtime: bool,
    /// Assembly-level diagnostics (chunk-dependency cycles).
    pub diags: Vec<Diagnostic>,
}

/// Per-chunk manifest facts.
#[derive(Debug, Clone)]
pub struct ChunkFileInfo {
    pub file: String,
    pub hash: String,
    pub integrity: String,
    pub deps: Vec<usize>,
    pub exports: Vec<String>,
    pub modules: Vec<String>,
    pub sources: Vec<SourceEntry>,
    pub decl_count: usize,
    pub raw_bytes: usize,
}

/// A per-module source entry: the `.dt` path, plus the companion path when
/// the module has an FFI companion.
#[derive(Debug, Clone)]
pub struct SourceEntry {
    pub devtype: String,
    pub companion: Option<String>,
}

struct Ctx<'a> {
    a: &'a Analysis,
    refs: &'a ProjectRefs,
    proj: &'a BTreeMap<String, String>,
    plan: &'a ChunkPlan,
    live: &'a BTreeMap<String, BTreeSet<String>>,
    public_path: String,
    project_root: std::path::PathBuf,
}

/// Assemble all chunks + the std runtime + the loader.
#[allow(clippy::too_many_arguments)]
pub fn assemble(
    a: &Analysis,
    refs: &ProjectRefs,
    proj: &BTreeMap<String, String>,
    plan: &ChunkPlan,
    live: &BTreeMap<String, BTreeSet<String>>,
    public_path: &str,
    project_root: &std::path::Path,
    anchor: Span,
) -> Assembled {
    let ctx = Ctx {
        a,
        refs,
        proj,
        plan,
        live,
        public_path: normalize_public_path(public_path),
        project_root: project_root.to_path_buf(),
    };

    // Chunk file paths depend on content hashes; a chunk that (statically or
    // via `import(P)`) references another embeds the target's hashed filename,
    // so hash in dependency order (targets first). A CYCLE among chunk
    // references has no hash fixed point — two content-hashed files cannot each
    // embed the other's final name — so it is REJECTED with a diagnostic (the
    // decided policy; the sanctioned runtime cycle-breaker is a `Loadable`
    // registry selecting among independent split points, doc §e).
    let (order, cycle) = hash_order(plan, refs);
    let mut diags = Vec::new();
    if !cycle.is_empty() {
        let names: Vec<String> = cycle
            .iter()
            .map(|&i| format!("`{}`", plan.chunks[i].name))
            .collect();
        diags.push(
            Diagnostic::new(
                ErrCode::ChunkConflict,
                anchor,
                format!(
                    "chunk dependency cycle among {}: content-hashed chunk filenames cannot embed each other",
                    names.join(", ")
                ),
            )
            .note("a cyclic import(P) (or cyclic cross-chunk static imports) has no hash fixed point")
            .help("break the cycle: hoist the shared code into a module both sides import statically, or select between independent split points via a Loadable registry (docs/reference/bundling.md, code splitting)"),
        );
    }

    let mut chunk_info: Vec<Option<ChunkFileInfo>> = vec![None; plan.chunks.len()];
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut std_seed: BTreeSet<String> = BTreeSet::new();
    let mut need_runtime = false;
    let mut need_prim = false;
    let mut user_companions: BTreeSet<String> = BTreeSet::new();

    for &ci in &order {
        let built = ctx.build_chunk(ci, &chunk_info, &cycle);
        std_seed.extend(built.std_seed);
        need_runtime |= built.need_runtime;
        need_prim |= built.need_prim;
        user_companions.extend(built.user_companions);
        files.insert(built.info.file.clone(), built.text.into_bytes());
        chunk_info[ci] = Some(built.info);
    }
    let chunk_files: Vec<ChunkFileInfo> = chunk_info.into_iter().map(|c| c.unwrap()).collect();

    // Deploy user (first-party) FFI companions next to their hosting chunk.
    for spec in &user_companions {
        // spec form: "<chunk_dir>|<base>|<src_path>"
        let parts: Vec<&str> = spec.split('\u{1}').collect();
        let (dir, base, src) = (parts[0], parts[1], parts[2]);
        let dst = if dir.is_empty() {
            format!("{base}.ffi.js")
        } else {
            format!("{dir}/{base}.ffi.js")
        };
        if let Ok(bytes) = std::fs::read(src) {
            files.insert(dst, bytes);
        }
    }

    // Std runtime closure: expand seeds through std-module std imports +
    // companions, emit each std module's JS (rewritten to its dist/std home).
    let std_modules = ctx.deploy_std(&std_seed, &mut files, &mut need_prim);

    // The loader + the shared Std.Prim kernel companion.
    if need_runtime {
        files.insert(
            "runtime.js".to_string(),
            RUNTIME_JS
                .replace("{{PRIM_SPEC}}", "./std/prim.ffi.js")
                .into_bytes(),
        );
        need_prim = true;
    }
    if need_prim {
        if let Some(src) = ctx.std_companion_src("Std.Prim") {
            if let Ok(bytes) = std::fs::read(&src) {
                files.insert("std/prim.ffi.js".to_string(), bytes);
            }
        }
    }

    Assembled {
        files,
        chunk_files,
        std_modules,
        emitted_runtime: need_runtime,
        diags,
    }
}

struct BuiltChunk {
    info: ChunkFileInfo,
    text: String,
    std_seed: BTreeSet<String>,
    need_runtime: bool,
    need_prim: bool,
    user_companions: BTreeSet<String>,
}

impl Ctx<'_> {
    /// The directory a chunk lands in, within `dist/`.
    fn chunk_dir(&self, chunk: &Chunk) -> String {
        match chunk.kind {
            ChunkKind::Entry => String::new(),
            ChunkKind::Async | ChunkKind::Shared => "chunks".to_string(),
        }
    }

    fn build_chunk(
        &self,
        ci: usize,
        done: &[Option<ChunkFileInfo>],
        cycle: &BTreeSet<usize>,
    ) -> BuiltChunk {
        let chunk = &self.plan.chunks[ci];
        let dir = self.chunk_dir(chunk);

        // Collect: kept decls (in order), merged named imports per rewritten
        // spec, verbatim (namespace) imports, dynamic-import rewrites.
        let mut body = String::new();
        // rewritten-spec -> ordered name tokens (BTreeSet keeps determinism).
        let mut named_imports: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut verbatim_imports: BTreeSet<String> = BTreeSet::new();
        let mut std_seed: BTreeSet<String> = BTreeSet::new();
        let mut need_runtime = false;
        let mut need_prim = false;
        let mut user_companions: BTreeSet<String> = BTreeSet::new();
        let mut dyn_rewrites: Vec<(usize, String, String)> = Vec::new();
        let mut deps: BTreeSet<usize> = BTreeSet::new();
        let mut decl_count = 0usize;
        let mut sources: Vec<SourceEntry> = Vec::new();

        // A provisional chunk filename is needed to compute relative specifiers.
        // The hash is content-dependent, but relative *directory depth* is not,
        // so specifiers computed against a placeholder-named file in the right
        // directory are correct; we hash the finished text afterwards.
        let provisional = self.chunk_path(&dir, &chunk.name, "0");

        for m in &chunk.modules {
            let Some(js) = self.proj.get(m) else { continue };
            let live = self.live.get(m).cloned().unwrap_or_default();
            sources.push(self.source_entry(m));
            let mut wrote_any = false;
            for seg in segment(js) {
                match seg {
                    Segment::Other => {}
                    Segment::Export => {}
                    Segment::Decl { name, text } => {
                        if live.contains(&name) {
                            if !wrote_any {
                                body.push_str(&format!("\n// module {m}\n"));
                                wrote_any = true;
                            }
                            body.push_str(&text);
                            body.push('\n');
                            decl_count += 1;
                        }
                    }
                    Segment::Import { spec, text } => {
                        self.route_import(
                            &spec,
                            &text,
                            &provisional,
                            &dir,
                            ci,
                            &mut named_imports,
                            &mut verbatim_imports,
                            &mut std_seed,
                            &mut need_runtime,
                            &mut need_prim,
                            &mut user_companions,
                            &mut deps,
                            done,
                            cycle,
                        );
                    }
                }
            }
        }

        // Dynamic import(P) rewrites: each async target's mirror specifier
        // becomes its hashed chunk URL. hash_order guarantees the target is
        // already hashed; a still-missing hash is either a REJECTED cycle
        // (diagnostic emitted — substitute a deterministic invalid placeholder
        // so output stays stable) or an internal ordering bug (hard error, never
        // a silently-stale URL).
        for (target, tci) in &self.plan.async_targets {
            let mirror = mirror_spec(target);
            let from = format!("import(\"{mirror}\")");
            if !body.contains(&from) {
                continue;
            }
            let url = match &done[*tci] {
                Some(info) => self.public_url(&info.file),
                None if cycle.contains(tci) => format!(
                    "{}INVALID-CHUNK-CYCLE/{}.js",
                    self.public_path,
                    sanitize(&self.plan.chunks[*tci].name)
                ),
                None => panic!(
                    "devtype_bundle internal error: chunk `{}` was hashed before its \
                     dynamic-import target `{}` — hash_order must order targets first",
                    chunk.name, self.plan.chunks[*tci].name
                ),
            };
            dyn_rewrites.push((*tci, from, format!("import(\"{url}\")")));
        }
        for (tci, from, to) in &dyn_rewrites {
            body = body.replace(from, to);
            deps.insert(*tci);
        }

        // Exports (live, source-ordered per the chunk root's surface).
        let exports = self.chunk_exports(chunk, done);

        // Entry-chunk manifest glue: pull __devtypeInitManifest from the loader and
        // wire the manifest object.
        let mut entry_glue = String::new();
        if chunk.kind == ChunkKind::Entry {
            let rt = rel(&provisional, "runtime.js");
            named_imports
                .entry(rt)
                .or_default()
                .insert("__devtypeInitManifest".to_string());
            need_runtime = true;
            let man = rel(&provisional, "manifest.json");
            entry_glue.push_str(&format!(
                "import manifest from \"{man}\" with {{ type: \"json\" }};\n"
            ));
            entry_glue.push_str("__devtypeInitManifest(manifest);\n");
        }

        // Assemble the final text.
        let mut text = String::new();
        text.push_str(&format!(
            "// {} chunk `{}` — generated by DevType.\n",
            chunk.kind.as_str(),
            chunk.name
        ));
        let mut import_lines: Vec<String> = Vec::new();
        for (spec, names) in &named_imports {
            import_lines.push(format!(
                "import {{ {} }} from \"{}\";",
                names.iter().cloned().collect::<Vec<_>>().join(", "),
                spec
            ));
        }
        for line in &verbatim_imports {
            import_lines.push(line.clone());
        }
        import_lines.sort();
        for l in &import_lines {
            text.push_str(l);
            text.push('\n');
        }
        if !entry_glue.is_empty() {
            text.push('\n');
            text.push_str(&entry_glue);
        }
        text.push_str(&body);
        if !exports.is_empty() {
            text.push_str(&format!("\nexport {{ {} }};\n", exports.join(", ")));
        }

        // Hash the finished text and finalize the filename.
        let hash = hash_hex(text.as_bytes());
        let file = self.chunk_path(&dir, &chunk.name, &hash);
        let raw_bytes = text.len();

        BuiltChunk {
            info: ChunkFileInfo {
                file,
                integrity: format!("blake3-{hash}"),
                hash,
                deps: deps.into_iter().collect(),
                exports,
                modules: chunk.modules.clone(),
                sources,
                decl_count,
                raw_bytes,
            },
            text,
            std_seed,
            need_runtime,
            need_prim,
            user_companions,
        }
    }

    /// Route one per-module `import` line: rewrite its specifier for the chunk's
    /// location and drop it if it points within the same chunk.
    #[allow(clippy::too_many_arguments)]
    fn route_import(
        &self,
        spec: &str,
        text: &str,
        provisional: &str,
        dir: &str,
        ci: usize,
        named: &mut BTreeMap<String, BTreeSet<String>>,
        verbatim: &mut BTreeSet<String>,
        std_seed: &mut BTreeSet<String>,
        need_runtime: &mut bool,
        need_prim: &mut bool,
        user_companions: &mut BTreeSet<String>,
        deps: &mut BTreeSet<usize>,
        done: &[Option<ChunkFileInfo>],
        cycle: &BTreeSet<usize>,
    ) {
        // The loader.
        if spec == "./runtime.js" {
            *need_runtime = true;
            let r = rel(provisional, "runtime.js");
            merge_import(named, verbatim, text, &r);
            return;
        }
        // Std kernel companion.
        if spec == "./std/prim.ffi.js" {
            *need_prim = true;
            let r = rel(provisional, "std/prim.ffi.js");
            merge_import(named, verbatim, text, &r);
            return;
        }
        // A std module (`./std/x.js`).
        if let Some(stdmod) = self.std_module_of_spec(spec) {
            std_seed.insert(stdmod.clone());
            let dest = std_dest(&stdmod);
            let r = rel(provisional, &dest);
            merge_import(named, verbatim, text, &r);
            return;
        }
        // A first-party module mirror (`./app/…​.js`).
        if let Some(target) = self.first_party_of_spec(spec) {
            if let Some(&tci) = self.plan.module_chunk.get(&target) {
                if tci == ci {
                    // Same chunk — the binding is in scope; drop the line.
                    return;
                }
                deps.insert(tci);
                let r = match &done[tci] {
                    Some(info) => rel(provisional, &info.file),
                    // A REJECTED chunk cycle (diagnostic emitted): substitute a
                    // deterministic invalid placeholder. Any other miss is an
                    // internal hash-ordering bug — hard error, never a silently
                    // dropped import.
                    None if cycle.contains(&tci) => format!(
                        "./INVALID-CHUNK-CYCLE/{}.js",
                        sanitize(&self.plan.chunks[tci].name)
                    ),
                    None => panic!(
                        "devtype_bundle internal error: chunk `{}` was hashed before \
                         its static-import target chunk `{}` — hash_order must \
                         order targets first",
                        self.plan.chunks[ci].name, self.plan.chunks[tci].name
                    ),
                };
                merge_import(named, verbatim, text, &r);
                return;
            }
            // Target dropped/empty — no runtime binding needed.
            return;
        }
        // A user (first-party) FFI companion (`./Base.ffi.js`, not under std).
        if spec.ends_with(".ffi.js") {
            if let Some(base) = spec
                .strip_prefix("./")
                .and_then(|s| s.strip_suffix(".ffi.js"))
            {
                let base_l = base.to_lowercase();
                if let Some(src) = self.companion_src_by_base(base) {
                    user_companions.insert(format!("{dir}\u{1}{base_l}\u{1}{}", src.display()));
                }
                // The companion is deployed in the SAME directory as its hosting
                // chunk, so it is always a `./` sibling regardless of depth.
                merge_import(named, verbatim, text, &format!("./{base_l}.ffi.js"));
            }
            return;
        }
        // Unknown specifier — pass through verbatim (external).
        verbatim.insert(text.to_string());
    }

    /// The live, source-ordered export surface of a chunk.
    fn chunk_exports(&self, chunk: &Chunk, done: &[Option<ChunkFileInfo>]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut push = |n: &str, out: &mut Vec<String>| {
            if seen.insert(n.to_string()) {
                out.push(n.to_string());
            }
        };
        match chunk.kind {
            ChunkKind::Entry => {
                if let Some(root) = &chunk.root {
                    if let Some(mr) = self.refs.modules.get(root) {
                        let live = self.live.get(root).cloned().unwrap_or_default();
                        for d in &mr.decls {
                            if d.exported && live.contains(&d.name) {
                                push(&d.name, &mut out);
                            }
                        }
                    }
                }
            }
            ChunkKind::Async => {
                if let Some(root) = &chunk.root {
                    if let Some(mr) = self.refs.modules.get(root) {
                        for r in &mr.reexports {
                            if !r.is_type {
                                push(&r.exported_name, &mut out);
                            }
                        }
                        let live = self.live.get(root).cloned().unwrap_or_default();
                        for d in &mr.decls {
                            if d.exported && live.contains(&d.name) {
                                push(&d.name, &mut out);
                            }
                        }
                    }
                }
            }
            ChunkKind::Shared => {}
        }
        // Anything another chunk imports from a module in this chunk.
        let my_index = self
            .plan
            .chunks
            .iter()
            .position(|c| c.id == chunk.id)
            .unwrap();
        let mut cross: BTreeSet<String> = BTreeSet::new();
        for (m, mr) in &self.refs.modules {
            let Some(&imp_ci) = self.plan.module_chunk.get(m) else {
                continue;
            };
            if imp_ci == my_index {
                continue;
            }
            for e in &mr.value_imports {
                if self.plan.module_chunk.get(&e.module) == Some(&my_index) {
                    for n in &e.names {
                        cross.insert(n.clone());
                    }
                }
            }
        }
        let mut cross: Vec<String> = cross.into_iter().collect();
        cross.sort();
        for n in cross {
            push(&n, &mut out);
        }
        let _ = done;
        out
    }

    // ---- std deploy ----------------------------------------------------

    fn deploy_std(
        &self,
        seed: &BTreeSet<String>,
        files: &mut BTreeMap<String, Vec<u8>>,
        need_prim: &mut bool,
    ) -> Vec<String> {
        // Closure over std->std imports + prim homes.
        let mut closure: BTreeSet<String> = BTreeSet::new();
        let mut work: Vec<String> = seed.iter().cloned().collect();
        while let Some(m) = work.pop() {
            if !closure.insert(m.clone()) {
                continue;
            }
            let Some(mr) = self.refs.modules.get(&m) else {
                continue;
            };
            for e in &mr.value_imports {
                if !crate::graph::is_first_party(&e.module) {
                    work.push(e.module.clone());
                }
            }
            for spec in &mr.std_specs {
                if spec == "./std/prim.ffi.js" {
                    *need_prim = true;
                } else if let Some(sm) = self.std_module_of_spec(spec) {
                    work.push(sm);
                }
            }
        }
        for m in &closure {
            let Some(js) = self.proj.get(m) else { continue };
            let rewritten = self.rewrite_std_module(m, js, need_prim);
            files.insert(std_dest(m), rewritten.into_bytes());
            // Companion.
            if let Some(src) = self.std_companion_src(m) {
                if let Ok(bytes) = std::fs::read(&src) {
                    files.insert(std_companion_dest(m), bytes);
                }
            }
        }
        closure.into_iter().collect()
    }

    /// Rewrite a std module's emitted JS for its `dist/std/` home: its own
    /// companion import lowercased to a sibling, sibling std imports flattened
    /// (`./std/x.js` → `./x.js`), the loader reached at `../runtime.js`.
    fn rewrite_std_module(&self, path: &str, js: &str, need_prim: &mut bool) -> String {
        let mut out = String::new();
        out.push_str(&format!("// std module {path} — deployed by DevType.\n"));
        for seg in segment(js) {
            match seg {
                Segment::Other => {}
                Segment::Import { spec, text } => {
                    let new_spec = if spec == "./runtime.js" {
                        "../runtime.js".to_string()
                    } else if spec == "./std/prim.ffi.js" {
                        *need_prim = true;
                        "./prim.ffi.js".to_string()
                    } else if let Some(sm) = self.std_module_of_spec(&spec) {
                        // Sibling std module.
                        format!("./{}", std_dest(&sm).strip_prefix("std/").unwrap())
                    } else if spec.ends_with(".ffi.js") {
                        // Own companion (`./String.ffi.js` → `./string.ffi.js`).
                        let base = spec
                            .strip_prefix("./")
                            .and_then(|s| s.strip_suffix(".ffi.js"))
                            .unwrap_or("")
                            .to_lowercase();
                        format!("./{base}.ffi.js")
                    } else {
                        spec.clone()
                    };
                    out.push_str(&replace_spec(&text, &spec, &new_spec));
                    out.push('\n');
                }
                Segment::Export => {
                    // Std modules ship whole (runtime); keep their export line.
                    // Re-emitted from the original text below.
                }
                Segment::Decl { text, .. } => {
                    out.push_str(&text);
                    out.push('\n');
                }
            }
        }
        // Re-append the original export line(s) verbatim (std is not shaken).
        for line in js.lines() {
            let t = line.trim_start();
            if t.starts_with("export {") || t.starts_with("export{") {
                out.push('\n');
                out.push_str(line);
                out.push('\n');
            }
        }
        out
    }

    // ---- specifier <-> module mapping ---------------------------------

    fn std_module_of_spec(&self, spec: &str) -> Option<String> {
        if !spec.starts_with("./std/") || !spec.ends_with(".js") || spec.ends_with(".ffi.js") {
            return None;
        }
        // Reverse the mirror: find the std module whose mirror equals `spec`.
        self.refs
            .modules
            .keys()
            .find(|p| !crate::graph::is_first_party(p) && mirror_spec(p) == spec)
            .cloned()
    }

    fn first_party_of_spec(&self, spec: &str) -> Option<String> {
        if !spec.ends_with(".js") || spec.ends_with(".ffi.js") {
            return None;
        }
        self.refs
            .modules
            .keys()
            .find(|p| crate::graph::is_first_party(p) && mirror_spec(p) == spec)
            .cloned()
    }

    // ---- source / companion paths -------------------------------------

    fn source_entry(&self, path: &str) -> SourceEntry {
        let mid = self.a.graph.by_path.get(path).copied();
        let devtype = mid
            .map(|id| {
                let fp = &self.a.graph.files[self.a.graph.module(id).file].path;
                self.relativize(fp)
            })
            .unwrap_or_else(|| path.to_string());
        let companion = self.std_companion_src(path).map(|p| self.relativize(&p));
        SourceEntry { devtype, companion }
    }

    /// The on-disk companion `.ffi.js` for a module, if the module declares
    /// foreign members and the sibling file exists.
    fn std_companion_src(&self, path: &str) -> Option<std::path::PathBuf> {
        let mr = self.refs.modules.get(path)?;
        if !mr.has_companion {
            return None;
        }
        let mid = self.a.graph.by_path.get(path).copied()?;
        let file = &self.a.graph.files[self.a.graph.module(mid).file].path;
        let base = path.rsplit('.').next().unwrap_or(path);
        let cand = file.with_file_name(format!("{base}.ffi.js"));
        cand.exists().then_some(cand)
    }

    fn companion_src_by_base(&self, base: &str) -> Option<std::path::PathBuf> {
        // Find a first-party module whose last segment == base and has a
        // companion on disk.
        for (p, mr) in &self.refs.modules {
            if !crate::graph::is_first_party(p) || !mr.has_companion {
                continue;
            }
            if p.rsplit('.').next() == Some(base) {
                if let Some(src) = self.std_companion_src(p) {
                    return Some(src);
                }
            }
        }
        None
    }

    fn relativize(&self, p: &std::path::Path) -> String {
        p.strip_prefix(&self.project_root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    }

    // ---- url helpers ---------------------------------------------------

    fn chunk_path(&self, dir: &str, name: &str, hash: &str) -> String {
        let fname = format!("{}.{hash}.js", sanitize(name));
        if dir.is_empty() {
            fname
        } else {
            format!("{dir}/{fname}")
        }
    }

    fn public_url(&self, path_in_dist: &str) -> String {
        format!("{}{}", self.public_path, path_in_dist)
    }
}

// ---- free helpers ----------------------------------------------------------

/// Merge one per-module import line into the chunk's import map under its
/// rewritten specifier (named imports coalesce; namespace/default imports pass
/// through verbatim with the specifier rewritten).
fn merge_import(
    named: &mut BTreeMap<String, BTreeSet<String>>,
    verbatim: &mut BTreeSet<String>,
    text: &str,
    new_spec: &str,
) {
    if let (Some(o), Some(c)) = (text.find('{'), text.find('}')) {
        if o < c {
            let list = &text[o + 1..c];
            let entry = named.entry(new_spec.to_string()).or_default();
            for tok in list.split(',') {
                let t = tok.trim();
                if !t.is_empty() {
                    entry.insert(t.to_string());
                }
            }
            return;
        }
    }
    // Namespace / default import: rewrite the specifier and keep verbatim.
    if let Some(old) = crate::jsmod::extract_from_spec(text) {
        verbatim.insert(replace_spec(text, &old, new_spec).trim_end().to_string());
    } else {
        verbatim.insert(text.to_string());
    }
}

fn replace_spec(text: &str, old: &str, new: &str) -> String {
    text.replacen(&format!("\"{old}\""), &format!("\"{new}\""), 1)
        .replacen(&format!("'{old}'"), &format!("\"{new}\""), 1)
}

/// The `./a/b/c.js` mirror specifier for a dotted module path (segments
/// lowercased) — the emitter's convention, reversible here.
pub fn mirror_spec(path: &str) -> String {
    let segs: Vec<String> = path.split('.').map(|s| s.to_lowercase()).collect();
    format!("./{}.js", segs.join("/"))
}

/// The `dist/std/…` destination for a std module.
fn std_dest(path: &str) -> String {
    // `Std.String` → `std/string.js`; `Std.Foo.Bar` → `std/foo/bar.js`.
    let rest: Vec<String> = path.split('.').skip(1).map(|s| s.to_lowercase()).collect();
    format!("std/{}.js", rest.join("/"))
}

fn std_companion_dest(path: &str) -> String {
    let base = path.rsplit('.').next().unwrap_or(path).to_lowercase();
    format!("std/{base}.ffi.js")
}

/// Relative specifier from `from` (a file path within dist) to `to`.
fn rel(from: &str, to: &str) -> String {
    let from_parts: Vec<&str> = from.split('/').collect();
    let from_dir = &from_parts[..from_parts.len().saturating_sub(1)];
    let to_parts: Vec<&str> = to.split('/').collect();
    // Common prefix length among directory segments.
    let to_dir = &to_parts[..to_parts.len().saturating_sub(1)];
    let mut i = 0;
    while i < from_dir.len() && i < to_dir.len() && from_dir[i] == to_dir[i] {
        i += 1;
    }
    let ups = from_dir.len() - i;
    let mut out = String::new();
    for _ in 0..ups {
        out.push_str("../");
    }
    for seg in &to_dir[i..] {
        out.push_str(seg);
        out.push('/');
    }
    let fname = to_parts.last().copied().unwrap_or("");
    let spec = format!("{out}{fname}");
    if spec.starts_with("../") {
        spec
    } else {
        format!("./{spec}")
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect()
}

fn hash_hex(bytes: &[u8]) -> String {
    let h = blake3::hash(bytes);
    h.to_hex()[..10].to_string()
}

fn normalize_public_path(p: &str) -> String {
    if p.is_empty() {
        "/".to_string()
    } else if p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}/")
    }
}

/// Hash/emit order: a chunk that (statically or dynamically) references another
/// must be assembled after it, so the target's hashed filename is known when the
/// referencing chunk embeds it. Dynamic edges come from the sidecar's
/// per-module `dyn_targets`, attributed to whichever chunk owns the module — so
/// a nested `import(P)` inside an async/shared chunk orders correctly, not just
/// entry-held sites.
///
/// Returns `(order, cycle_members)`: `cycle_members` is the set of chunks on a
/// reference cycle (no hash fixed point — rejected by the caller with a
/// diagnostic); they are appended to the order deterministically so output
/// stays stable even for a failed build.
fn hash_order(plan: &ChunkPlan, refs: &ProjectRefs) -> (Vec<usize>, BTreeSet<usize>) {
    let n = plan.chunks.len();
    // Edge ci -> cj when a module in ci references (import / re-export /
    // import(P)) a module in cj (cj must be hashed first).
    let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut indeg = vec![0usize; n];
    let add = |from: usize, to: usize, adj: &mut Vec<BTreeSet<usize>>, indeg: &mut Vec<usize>| {
        if from != to && adj[to].insert(from) {
            indeg[from] += 1;
        }
    };
    for (ci, chunk) in plan.chunks.iter().enumerate() {
        for m in &chunk.modules {
            if let Some(mr) = refs.modules.get(m) {
                for e in &mr.value_imports {
                    if let Some(&tci) = plan.module_chunk.get(&e.module) {
                        add(ci, tci, &mut adj, &mut indeg);
                    }
                }
                for r in &mr.reexports {
                    if r.is_type {
                        continue;
                    }
                    if let Some(fm) = &r.from_module {
                        if let Some(&tci) = plan.module_chunk.get(fm) {
                            add(ci, tci, &mut adj, &mut indeg);
                        }
                    }
                }
                // The chunk holding an `import(P)` SITE embeds the target
                // chunk's hashed URL — wherever that site lives (entry, async,
                // or shared chunk).
                for t in &mr.dyn_targets {
                    if let Some(&tci) = plan.async_targets.get(t) {
                        add(ci, tci, &mut adj, &mut indeg);
                    }
                }
            }
        }
    }
    // Kahn, lex (index) order.
    let mut ready: Vec<usize> = (0..n).filter(|i| indeg[*i] == 0).collect();
    ready.sort_unstable();
    let mut out = Vec::new();
    let mut ready = std::collections::VecDeque::from(ready);
    while let Some(x) = ready.pop_front() {
        out.push(x);
        let mut newly = Vec::new();
        for &s in &adj[x] {
            indeg[s] -= 1;
            if indeg[s] == 0 {
                newly.push(s);
            }
        }
        newly.sort_unstable();
        for nx in newly {
            ready.push_back(nx);
        }
    }
    // Leftovers are on a cycle: report them, and append in index order so the
    // (failed) build output is still deterministic.
    let mut cycle: BTreeSet<usize> = BTreeSet::new();
    if out.len() != n {
        for i in 0..n {
            if !out.contains(&i) {
                cycle.insert(i);
                out.push(i);
            }
        }
    }
    (out, cycle)
}
