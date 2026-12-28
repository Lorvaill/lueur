#!/bin/sh
# Lance cargo avec la toolchain locale du projet : ./c.sh build --release
cd "$(dirname "$0")" || exit 1
export RUSTUP_HOME="$(cygpath -w "$PWD/.toolchain/rustup")" CARGO_HOME="$(cygpath -w "$PWD/.toolchain/cargo")"
exec .toolchain/cargo/bin/cargo.exe "$@"
