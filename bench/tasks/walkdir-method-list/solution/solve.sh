#!/bin/bash
set -euo pipefail
cat > /app/METHODS.md <<'DOC'
# Reference

- `WalkDir::new`
- `WalkDir::min_depth`
- `WalkDir::max_depth`
- `WalkDir::follow_links`
- `WalkDir::follow_root_links`
- `WalkDir::max_open`
- `WalkDir::sort_by`
- `WalkDir::sort_by_key`
- `WalkDir::sort_by_file_name`
- `WalkDir::contents_first`
- `WalkDir::same_file_system`
- `IntoIter::skip_current_dir`
- `IntoIter::filter_entry`
- `DirEntry::path`
- `DirEntry::into_path`
- `DirEntry::path_is_symlink`
- `DirEntry::metadata`
- `DirEntry::file_type`
- `DirEntry::file_name`
- `DirEntry::depth`
DOC
