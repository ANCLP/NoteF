//! Zero-panic synthetic 5,000-note vault benchmark comparing cold start vs NTF1 binary cache.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use notef_core::{
    load_vault_cache, save_vault_cache, scan_vault, scan_vault_metadata, CachedNoteEntry,
    NoteIndex, ScanConfig, SearchIndex, SearchMode, SearchQuery, UpsertOutcome, VaultCache,
};

const NOTE_COUNT: usize = 5_000;
const FOLDER_COUNT: usize = 25;

struct TempBenchVault {
    root: PathBuf,
}

impl TempBenchVault {
    fn create() -> std::io::Result<Self> {
        let root = std::env::temp_dir().join(format!("notef_bench_vault_{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root)?;
        }
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }
}

impl Drop for TempBenchVault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn generate_synthetic_vault(vault: &TempBenchVault) -> std::io::Result<()> {
    for f in 0..FOLDER_COUNT {
        fs::create_dir_all(vault.root.join(format!("Area-{f:02}")))?;
    }

    for i in 0..NOTE_COUNT {
        let folder = format!("Area-{:02}", i % FOLDER_COUNT);
        let next_a = (i + 1) % NOTE_COUNT;
        let next_b = (i + 7) % NOTE_COUNT;
        let tag_group = i % 12;
        let content = format!(
            "---\n\
            title: Synthetic Note {i:04}\n\
            aliases: [Note-{i:04}, Alias-{i}]\n\
            tags: [rust, bench-group-{tag_group}, topic-{}]\n\
            ---\n\
            # Synthetic Note {i:04}\n\
            \n\
            ## Architecture Overview\n\
            This note links to [[note-{next_a:04}]] and [[note-{next_b:04}#Implementation]].\n\
            \n\
            ## Implementation\n\
            Local-first knowledge graph entry #{i} covering incremental indexing, cache codecs, and search latency. #perf #notef\n",
            i % 20
        );
        let path = vault.root.join(&folder).join(format!("note-{i:04}.md"));
        fs::write(path, content.as_bytes())?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let vault = TempBenchVault::create()?;
    let gen_start = Instant::now();
    generate_synthetic_vault(&vault)?;
    println!(
        "Generated {NOTE_COUNT} synthetic Markdown notes in {:.2} ms",
        gen_start.elapsed().as_secs_f64() * 1000.0
    );

    let config = ScanConfig::default();

    // 1. Cold start: scan_vault + parse + NoteIndex::upsert_note + SearchIndex::upsert_note
    let cold_start = Instant::now();
    let scan = scan_vault(&vault.root, &config)?;
    let scan_ms = cold_start.elapsed().as_secs_f64() * 1000.0;

    let mut cold_index = NoteIndex::new();
    let mut cold_search = SearchIndex::new();
    let mut sizes = HashMap::with_capacity(scan.notes.len());
    for scanned in &scan.notes {
        sizes.insert(scanned.rel_path.clone(), scanned.content.len() as u64);
        let id = match cold_index.upsert_note(
            &scanned.rel_path,
            &scanned.content,
            scanned.modified_ns,
        ) {
            UpsertOutcome::Inserted { id }
            | UpsertOutcome::Updated { id }
            | UpsertOutcome::Unchanged { id } => id,
        };
        if let Some(rec) = cold_index.get_note(id) {
            cold_search.upsert_note(rec, &scanned.content);
        }
    }
    let cold_total_ms = cold_start.elapsed().as_secs_f64() * 1000.0;

    // 2. Persist binary cache
    let entries: Vec<CachedNoteEntry> = cold_index
        .iter_notes()
        .map(|rec| CachedNoteEntry {
            rel_path: rec.rel_path.clone(),
            title: rec.title.clone(),
            content_hash: rec.content_hash,
            modified_ns: rec.modified_ns,
            file_size: sizes.get(&rec.rel_path).copied().unwrap_or(0),
            headings: rec.headings.clone(),
            aliases: rec.aliases.clone(),
            tags: rec.tags.clone(),
            outgoing_links: rec.outgoing_links.clone(),
            properties: rec.properties.clone(),
        })
        .collect();
    let cache_payload = VaultCache {
        dirs: scan.dirs,
        entries,
    };

    let save_start = Instant::now();
    save_vault_cache(&vault.root, &cache_payload)?;
    let save_ms = save_start.elapsed().as_secs_f64() * 1000.0;
    let cache_bytes = fs::metadata(notef_core::cache::cache_file_path(&vault.root))?.len();

    // 3. Warm start: load_vault_cache + NoteIndex::from_cache + SearchIndex::hydrate_metadata
    let warm_start = Instant::now();
    let loaded_cache = load_vault_cache(&vault.root)?
        .ok_or_else(|| std::io::Error::other("expected cache to exist"))?;
    let warm_index = NoteIndex::from_cache(loaded_cache.entries);
    let mut warm_search = SearchIndex::new();
    warm_search.hydrate_metadata(&warm_index);
    let warm_ms = warm_start.elapsed().as_secs_f64() * 1000.0;

    // 4. Incremental metadata-only reconciliation check
    let meta_start = Instant::now();
    let meta_scan = scan_vault_metadata(&vault.root, &config)?;
    let meta_ms = meta_start.elapsed().as_secs_f64() * 1000.0;

    // 5. Quick Switcher search latency on metadata-hydrated SearchIndex
    let q_all = warm_search.search(SearchQuery {
        text: "Synthetic 42",
        mode: SearchMode::All,
        limit: 25,
    });
    let q_notes = warm_search.search(SearchQuery {
        text: "note-2500",
        mode: SearchMode::Notes,
        limit: 25,
    });
    let q_headings = warm_search.search(SearchQuery {
        text: "Implementation",
        mode: SearchMode::Headings,
        limit: 25,
    });
    let q_tags = warm_search.search(SearchQuery {
        text: "bench-group-5",
        mode: SearchMode::Tags,
        limit: 25,
    });

    println!(
        "Cold scan_vault:         {scan_ms:.2} ms ({} notes)",
        scan.notes.len()
    );
    println!(
        "Cold total (scan+index): {cold_total_ms:.2} ms ({} notes)",
        cold_index.len()
    );
    println!(
        "Save NTF1 cache:         {save_ms:.2} ms ({:.2} MiB)",
        cache_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "Warm load+hydrate:       {warm_ms:.2} ms ({} notes, {:.1}x faster)",
        warm_index.len(),
        cold_total_ms / warm_ms.max(0.001)
    );
    println!(
        "Metadata-only walk:      {meta_ms:.2} ms ({} notes)",
        meta_scan.notes.len()
    );
    println!(
        "Search All:              {} us ({} matches)",
        q_all.elapsed_us, q_all.total_matches
    );
    println!(
        "Search Notes:            {} us ({} matches)",
        q_notes.elapsed_us, q_notes.total_matches
    );
    println!(
        "Search Headings:         {} us ({} matches)",
        q_headings.elapsed_us, q_headings.total_matches
    );
    println!(
        "Search Tags:             {} us ({} matches)",
        q_tags.elapsed_us, q_tags.total_matches
    );

    Ok(())
}
