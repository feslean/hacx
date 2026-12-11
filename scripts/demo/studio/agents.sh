#!/bin/bash
# Simulate agents at work in the demo clone: each claims a file, then edits it
# every couple of seconds, for $1 rounds (default 20).
cd "$(dirname "$0")/hacx"
HX=~/.hacx/hacx-cli-v0.0.4-x86_64-pc-windows-msvc/hx.exe
declare -A WHO=(
  [claude-code]=crates/hx-engine/src/explore.rs
  [codex]=crates/hx-engine/src/merge.rs
  [gemini-cli]=crates/hx-engine/src/edit.rs
)
for a in "${!WHO[@]}"; do
  "$HX" claim "${WHO[$a]}" --as "$a" --note "working on it" >/dev/null 2>&1
done
for ((i = 0; i < ${1:-20}; i++)); do
  for a in claude-code codex gemini-cli; do
    printf '\n// %s: step %d\n' "$a" "$i" >> "${WHO[$a]}"
    "$HX" who >/dev/null 2>&1 # keeps the agents' presence fresh
    sleep 0.7
  done
done
