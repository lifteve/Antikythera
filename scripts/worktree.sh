#!/bin/sh
# Run from a normal Antikythera clone or one of its linked worktrees.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: sh scripts/worktree.sh feat/my-task" >&2
    exit 2
fi
branch=$1
git check-ref-format --branch "$branch" >/dev/null
common=$(git rev-parse --path-format=absolute --git-common-dir)
case "$common" in
    */.git) root=${common%/.git} ;;
    *) echo "A standard non-bare clone is required." >&2; exit 1 ;;
esac
base="$root/.worktrees"
config="$base/.cargo/config.toml"
name=$(printf '%s' "$branch" | tr / -)
git fetch origin main
mkdir -p "$base/.cargo"
# Cargo resolves this relative to .worktrees. Keep final binaries local.
setting='build.build-dir = "../target"'
if [ ! -e "$config" ]; then
    (set -C; printf '%s\n' "$setting" > "$config")
fi
if [ "$(cat "$config")" != "$setting" ] || [ -e "$base/.cargo/config" ]; then
    echo "Conflicting Cargo configuration in $base/.cargo" >&2
    exit 1
fi
git worktree add --no-track -b "$branch" "$base/$name" origin/main
printf '%s\n' "$base/$name"
