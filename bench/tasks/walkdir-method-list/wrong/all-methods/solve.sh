#!/bin/bash
# Lists the private and trait methods as well.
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
- `DirEntry::clone`
- `DirEntry::fmt`
- `DirEntry::ino`
- `DirEntry::metadata_internal`
- `IntoIter::check_loop`
- `IntoIter::follow`
- `IntoIter::get_deferred_dir`
- `IntoIter::handle_entry`
- `IntoIter::is_same_file_system`
- `IntoIter::next`
- `IntoIter::pop`
- `IntoIter::push`
- `IntoIter::skippable`
- `WalkDir::into_iter`
DOC
