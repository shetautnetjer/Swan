#!/usr/bin/env bash
# Fetches the pinned Goose compiler, rust-analyzer, clangd, lua-language-server, PHPantom,
# the shader language server, Blender's Python stubs, the .NET SDK with
# csharp-ls and scip-dotnet, a JDK, scip-java,
# scip-clang, clang's headers and CUDA headers into .tools/ and the
# SCIP indexers for TypeScript and Python, and pyright, into tools/node_modules. Nothing is
# installed system-wide.
set -euo pipefail
cd "$(dirname "$0")/.."
# Language groups to fetch, comma-separated (default: all of them). The
# Goose compiler, the TypeScript/JavaScript and Python indexers and pyright
# always come. For example: SWAN_LANGS=rust,c scripts/fetch-tools.sh
#   rust  rust-analyzer          java  JDK, scip-java, Kotlin server
#   c     scip-clang, clang headers, CUDA headers, clangd
#   game  lua-language-server, shader server, Blender stubs
#   csharp  .NET SDK, csharp-ls, scip-dotnet
#   go    SolidLSP, Go and gopls
#   php   SolidLSP and PHPantom
# Lua (game) is mapped through SolidLSP too, so it comes with it.
want() { [ -z "${SWAN_LANGS:-}" ] || [[ ",$SWAN_LANGS," == *",$1,"* ]]; }
want_solidlsp() { want go || want game || want php; }
# SWAN_RUNTIME_ONLY=1 provisions only the SCIP map indexers for the chosen
# languages into .tools/ (this is what `swan-up install` runs against an
# installed prefix). It skips the Goose compiler, the live-error language
# servers, pyright/ruff, the npm install and the submodule update -- those are
# for a dev checkout, and the TypeScript/Python indexers already ship in the
# package. The build-only prerequisites (cc, node, npm, bun) are not needed.
runtime_only=${SWAN_RUNTIME_ONLY:-}
# Everything this script and the build need, checked before any download.
missing=()
if [ -n "$runtime_only" ]; then
  need="bash curl tar gzip sha256sum"
  want c && need="$need git uv"
  want csharp && need="$need sha512sum"
  for c in $need; do command -v "$c" >/dev/null 2>&1 || missing+=("$c"); done
else
for c in bash git curl tar gzip unzip sha256sum sha512sum cc node npm bun uv; do
  command -v "$c" >/dev/null 2>&1 || missing+=("$c")
done
if command -v node >/dev/null 2>&1; then
  nv=$(node -p 'process.versions.node' 2>/dev/null || echo 0)
  if ! printf '22.22.2\n%s\n' "$nv" | sort -V -C; then missing+=("node>=22.22.2 (found $nv)"); fi
fi
fi
if [ ${#missing[@]} -gt 0 ]; then
  echo "fetch-tools: missing before anything is downloaded: ${missing[*]}" >&2
  echo "  Ubuntu/Debian: sudo apt-get install -y git build-essential curl unzip xz-utils python3" >&2
  echo "  uv:   curl -LsSf https://astral.sh/uv/install.sh | sh" >&2
  echo "  bun:  curl -fsSL https://bun.sh/install | bash" >&2
  echo "  node: 22.22.2 or later from https://nodejs.org (Ubuntu's own package is older)" >&2
  exit 2
fi
# Tree-sitter C runtime and grammars (pinned commit from goose-treesitter),
# fetched into .tools/treesitter/ for rust/build.rs without needing Goose.
TREESITTER_COMMIT=59313e9da0b9f1cce8df83cabe53ed73fa92345c
TREESITTER_SHORT=${TREESITTER_COMMIT:0:12}
if [ -z "$runtime_only" ] && [ ! -f .tools/treesitter/treesitter.build ]; then
  legacy_ts="${GOOSE_HOME:-$PWD/.tools/goose-home}/pkg/github.com/shetautnetjer/goose-treesitter/$TREESITTER_SHORT"
  if [ -f "$legacy_ts/treesitter.build" ]; then
    rm -rf .tools/treesitter.tmp
    cp -a "$legacy_ts" .tools/treesitter.tmp
    mv -T .tools/treesitter.tmp .tools/treesitter
  else
    rm -rf .tools/treesitter.tmp
    mkdir -p .tools/treesitter.tmp
    git -C .tools/treesitter.tmp init -q
    git -C .tools/treesitter.tmp fetch -q --depth 1 https://github.com/shetautnetjer/goose-treesitter.git "$TREESITTER_COMMIT"
    git -C .tools/treesitter.tmp checkout -q FETCH_HEAD
    rm -rf .tools/treesitter.tmp/.git
    mv -T .tools/treesitter.tmp .tools/treesitter
  fi
fi
GOOSE_TAG=v2026.3
GOOSE_SHA256=06ac30284338269d3996d457412bf4f2b47c1f9a5601de65b6317187fe78d5c9
dir=.tools/goose/goose-$GOOSE_TAG-linux-x64
# Installs fetch it too (28 MB): its language server is what maps Goose
# repos and reports their errors live.
if [ ! -x "$dir/goose" ]; then
  mkdir -p .tools/dl .tools/goose
  tgz=.tools/dl/goose-$GOOSE_TAG-linux-x64.tar.gz
  curl -fsSL -o "$tgz" "https://github.com/aardappel/goose/releases/download/$GOOSE_TAG/goose-$GOOSE_TAG-linux-x64.tar.gz"
  echo "$GOOSE_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C .tools/goose
fi
# rust-analyzer, for Rust repos (its built-in `scip` command).
RA_TAG=2026-10-19
RA_SHA256=8fde1c9dae81459f98e99eedae3654846a9166abea686306c26e57773be558da
if want rust && [ ! -x .tools/rust-analyzer/rust-analyzer ]; then
  mkdir -p .tools/rust-analyzer
  gz=.tools/rust-analyzer/rust-analyzer-$RA_TAG.gz
  curl -fsSL -o "$gz" "https://github.com/rust-lang/rust-analyzer/releases/download/$RA_TAG/rust-analyzer-x86_64-unknown-linux-gnu.gz"
  echo "$RA_SHA256  $gz" | sha256sum -c -
  gunzip -c "$gz" > .tools/rust-analyzer/rust-analyzer
  chmod +x .tools/rust-analyzer/rust-analyzer
fi
# A JDK and scip-java, for Java repos. The scip-java launcher fetches its own
# jars on first use.
JDK=jdk-21.0.13+9
JDK_SHA256=d7f5d5cf865a2902b70ff549b97586a7d3f234e016f041ab447ea740c7d66d1c
if want java && [ ! -x ".tools/jdk/$JDK/bin/java" ]; then
  mkdir -p .tools/jdk
  curl -fsSL -o .tools/jdk/jdk21.tgz "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13%2B9/OpenJDK21U-jdk_x64_linux_hotspot_21.0.13_9.tar.gz"
  echo "$JDK_SHA256  .tools/jdk/jdk21.tgz" | sha256sum -c -
  tar -xzf .tools/jdk/jdk21.tgz -C .tools/jdk
fi
# One folder per version, so a new pin is fetched rather than an old binary
# kept; src/pipeline.goose's SCIP_JAVA names the same one. Older versions
# beside it are left alone (a running swan may use one).
SCIP_JAVA=v0.14.1
SCIP_JAVA_SHA256=06be799e2d9914e142ede285bb21c0f077e9ea84b6a835c90893c2fb048eeb53
sj=.tools/scip-java/$SCIP_JAVA
if want java && [ ! -x "$sj/scip-java" ]; then
  mkdir -p "$sj"
  curl -fsSL -o "$sj/scip-java.dl" "https://github.com/scip-code/scip-java/releases/download/$SCIP_JAVA/scip-java-$SCIP_JAVA"
  echo "$SCIP_JAVA_SHA256  $sj/scip-java.dl" | sha256sum -c -
  chmod +x "$sj/scip-java.dl"
  mv "$sj/scip-java.dl" "$sj/scip-java"
fi
# scip-clang, for C, C++ and CUDA.
SCIP_CLANG=v0.4.1
SCIP_CLANG_SHA256=a434d26a079fd80e1996ba79276cb1ef86b2b2ad28b13e24386285db32c59046
if want c && [ ! -x .tools/scip-clang/scip-clang ]; then
  mkdir -p .tools/scip-clang
  curl -fsSL -o .tools/scip-clang/scip-clang "https://github.com/sourcegraph/scip-clang/releases/download/$SCIP_CLANG/scip-clang-x86_64-linux"
  echo "$SCIP_CLANG_SHA256  .tools/scip-clang/scip-clang" | sha256sum -c -
  chmod +x .tools/scip-clang/scip-clang
fi
# clang 21's builtin headers (scip-clang 0.4.1 is built on clang 21) and a
# stand-in clang++ that tells scip-clang where they are. CUDA indexing needs
# __clang_cuda_runtime_wrapper.h from them. A sparse checkout is ~8 MB, where
# a full LLVM release is 2 GB.
if want c && [ ! -x .tools/llvm/bin/clang++ ]; then
  mkdir -p .tools/llvm/bin
  git clone -q --depth 1 --branch llvmorg-21.1.0 --filter=blob:none --sparse https://github.com/llvm/llvm-project.git .tools/llvm/src
  git -C .tools/llvm/src sparse-checkout set clang/lib/Headers
  rm -rf .tools/llvm/resource && mkdir -p .tools/llvm/resource
  cp -r .tools/llvm/src/clang/lib/Headers .tools/llvm/resource/include
  res="$PWD/.tools/llvm/resource" bin="$PWD/.tools/llvm/bin"
  cat > .tools/llvm/bin/clang++ <<STUB
#!/bin/sh
# Stand-in for clang++ for scip-clang, which asks a compiler only where
# clang's builtin headers are (-print-resource-dir) and where it is
# installed (-###).
for a in "\$@"; do
  case "\$a" in
    -print-resource-dir) echo "$res"; exit 0;;
    -###) echo "clang version 21.1.0 (swan stand-in)" >&2; echo "InstalledDir: $bin" >&2; exit 0;;
  esac
done
echo "swan's clang++ stand-in only answers -print-resource-dir and -### (got: \$*)" >&2
exit 1
STUB
  chmod +x .tools/llvm/bin/clang++
  ln -sf clang++ .tools/llvm/bin/clang
fi
# CUDA headers without the CUDA toolkit: NVIDIA's own pip wheels, laid out
# the way clang's --cuda-path expects. No nvcc and no GPU are needed to index.
if want c && [ ! -d .tools/cuda-sdk/include ]; then
  uv venv -q .tools/cuda-venv
  uv pip install -q --python .tools/cuda-venv/bin/python nvidia-cuda-runtime-cu12==12.9.79 \
    nvidia-cuda-nvcc-cu12==12.9.86 nvidia-cuda-cccl-cu12==12.9.27 nvidia-curand-cu12
  sp=$(ls -d "$PWD"/.tools/cuda-venv/lib/python*/site-packages/nvidia)
  mkdir -p .tools/cuda-sdk/include .tools/cuda-sdk/bin .tools/cuda-sdk/lib64
  for d in cuda_runtime cuda_nvcc cuda_cccl curand; do
    [ -d "$sp/$d/include" ] && for f in "$sp/$d/include"/*; do ln -sfn "$f" .tools/cuda-sdk/include/; done
  done
  ln -sfn "$sp/cuda_nvcc/nvvm" .tools/cuda-sdk/nvvm
  ln -sf "$sp/cuda_nvcc/bin/ptxas" .tools/cuda-sdk/bin/ptxas
  for f in "$sp"/cuda_runtime/lib/*; do ln -sf "$f" .tools/cuda-sdk/lib64/; done
  echo '{"cuda":{"name":"CUDA SDK","version":"12.9.1"}}' > .tools/cuda-sdk/version.json
fi
# ruff (lint, format) and pytest for Python repos without their own.
if [ -z "$runtime_only" ] && [ ! -x .tools/py-tools/bin/ruff ]; then
  uv venv -q .tools/py-tools
  uv pip install -q --python .tools/py-tools/bin/python ruff==0.17.2 pytest==9.1.1
fi
# JetBrains' Kotlin language server (standalone, with its own JBR), for live
# Kotlin answers. About 1.5 GB unpacked; it keeps its caches in the map's
# folder (--system-path).
KLS=271.2085.0
KLS_SHA256=e398e799027f41749ea33faa57470307d13d40f910961858c7e30adbd778ae08
if [ -z "$runtime_only" ] && want java && [ ! -x ".tools/kotlin-lsp/kotlin-server-$KLS/bin/intellij-server" ]; then
  mkdir -p .tools/kotlin-lsp
  tgz=.tools/kotlin-lsp/kotlin-server-$KLS.tar.gz
  curl -fsSL -o "$tgz" "https://download.jetbrains.com/language-server/kotlin-server/$KLS/kotlin-server-$KLS.tar.gz"
  echo "$KLS_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C .tools/kotlin-lsp
  rm "$tgz"
fi
# Eclipse JDT LS for live Java answers (the server Serena's SolidLSP uses),
# on its own Temurin 25 runtime: since 1.62 it needs Java 25, and Swan's JDK
# 21 stays as scip-java and Gradle want it. About 175 MB unpacked, so installs
# (SWAN_RUNTIME_ONLY) fetch it too: live Java answers need no trust.
JDTLS=1.63.0
JDTLS_BUILD=202610191322
JDTLS_SHA256=b1f2abe0b3cccb462cf64fb4a5587c7d09df60cf8be7748b152cbd89d018bdc4
JDTLS_JRE=25.0.5_8
JDTLS_JRE_SHA256=6fac98f0c8202efc3135a9e9e42aa61963ec42d1c5cbb40caf231e7b14a24ef6
if want java && [ ! -d ".tools/jdtls/$JDTLS/plugins" ]; then
  mkdir -p ".tools/jdtls/$JDTLS"
  tgz=.tools/jdtls/jdtls.tgz
  curl -fsSL -o "$tgz" "https://download.eclipse.org/jdtls/milestones/$JDTLS/jdt-language-server-$JDTLS-$JDTLS_BUILD.tar.gz"
  echo "$JDTLS_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C ".tools/jdtls/$JDTLS"
  rm "$tgz"
fi
if want java && [ ! -x ".tools/jdtls/jre/jdk-${JDTLS_JRE/_/+}-jre/bin/java" ]; then
  mkdir -p .tools/jdtls/jre
  tgz=.tools/jdtls/jre.tgz
  curl -fsSL -o "$tgz" "https://github.com/adoptium/temurin25-binaries/releases/download/jdk-${JDTLS_JRE/_/%2B}/OpenJDK25U-jre_x64_linux_hotspot_$JDTLS_JRE.tar.gz"
  echo "$JDTLS_JRE_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C .tools/jdtls/jre
  rm "$tgz"
fi
# Go, through SolidLSP: Serena's language-server layer (MIT) knows how to
# start, configure and wait for each language's server, and tools/solidlsp/
# bridge.py puts it behind Swan's own client. Only src/solidlsp and its
# licence are taken from the Serena repository: the two helpers it imports
# from the GPL application are Swan's own (tools/solidlsp/shim). Go comes
# with its own toolchain and gopls, so a Go repo is mapped whether or not
# Go is installed. About 400 MB unpacked.
SOLIDLSP_COMMIT=0cef825f802d5323f8cb4bda3a5af52bf704770f
SOLIDLSP_SHA256=7516525421621cfe459d05dd8bc9f885bf9dfaa79e07a64a42ce77861fde466a
GO_VERSION=1.27.4
GO_SHA256=7226736c2339719cda28fbf3a54d71aa63bcefe376e98cef00034268dab24840
GOPLS_VERSION=v0.24.0
if want_solidlsp && [ ! -d .tools/solidlsp/src/solidlsp ]; then
  mkdir -p .tools/solidlsp .tools/dl
  tgz=.tools/dl/serena-$SOLIDLSP_COMMIT.tar.gz
  curl -fsSL -o "$tgz" "https://github.com/oraios/serena/archive/$SOLIDLSP_COMMIT.tar.gz"
  echo "$SOLIDLSP_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C .tools/solidlsp --strip-components=1 \
    "serena-$SOLIDLSP_COMMIT/src/solidlsp" "serena-$SOLIDLSP_COMMIT/LICENSE" "serena-$SOLIDLSP_COMMIT/LICENSES/MIT.txt"
  rm "$tgz"
fi
if want_solidlsp && [ ! -x .tools/solidlsp/venv/bin/python ]; then
  uv venv -q --python 3.12 .tools/solidlsp/venv
  uv pip install -q --python .tools/solidlsp/venv/bin/python overrides==7.7.0 sensai-utils==1.5.0 psutil==7.0.0 \
    requests==2.33.0 urllib3==2.8.0 pathspec==0.12.1 typing-extensions==4.16.0 ruamel.yaml==0.18.14 filelock==3.25.2 \
    oslex==2.0.0 pygls==2.1.1 lsprotocol==2025.0.0 beautifulsoup4==4.14.2 joblib==1.5.1 pyyaml==6.0.2 charset-normalizer==3.4.6
fi
if want go && [ ! -x .tools/go/bin/go ]; then
  mkdir -p .tools/dl
  tgz=.tools/dl/go$GO_VERSION.linux-amd64.tar.gz
  curl -fsSL -o "$tgz" "https://go.dev/dl/go$GO_VERSION.linux-amd64.tar.gz"
  echo "$GO_SHA256  $tgz" | sha256sum -c -
  tar -xzf "$tgz" -C .tools
  rm "$tgz"
fi
if want go && [ ! -x .tools/gopls/gopls ]; then
  # Built by Swan's own Go; the module and its dependencies are verified by Go's checksum database.
  mkdir -p .tools/gopls
  gp="$PWD/.tools/dl/gopath"
  GOBIN="$PWD/.tools/gopls" GOPATH="$gp" GOCACHE="$PWD/.tools/dl/go-build" GOTOOLCHAIN=local GOFLAGS=-mod=mod \
    .tools/go/bin/go install "golang.org/x/tools/gopls@$GOPLS_VERSION"
  GOPATH="$gp" .tools/go/bin/go clean -modcache
  rm -rf "$gp" .tools/dl/go-build
fi
# Gradle, as the Kotlin server and Kotlin maps run it, keeps its home here;
# its daemons quit after 10 idle minutes and keep to 2 GB.
mkdir -p .tools/gradle-home
[ -f .tools/gradle-home/gradle.properties ] || printf 'org.gradle.daemon.idletimeout=600000\norg.gradle.jvmargs=-Xmx2g\n' > .tools/gradle-home/gradle.properties
# Language servers for game and 3D code (live errors): clangd for C and C++,
# lua-language-server, and shader-validator's server for GLSL, HLSL and WGSL;
# plus Blender's Python stubs (fake-bpy-module) so pyright knows bpy.
fetch_zip() {   # dir url sha256 kind
  [ -e ".tools/$1/.done" ] && return 0
  mkdir -p ".tools/$1"
  curl -fsSL -o ".tools/$1/dl" "$2"
  echo "$3  .tools/$1/dl" | sha256sum -c -
  case "$4" in
    zip) unzip -q -o ".tools/$1/dl" -d ".tools/$1" ;;
    tgz) tar -xzf ".tools/$1/dl" -C ".tools/$1" ;;
  esac
  rm ".tools/$1/dl"
  touch ".tools/$1/.done"
}
[ -z "$runtime_only" ] && want c && fetch_zip clangd https://github.com/clangd/clangd/releases/download/23.1.0/clangd-linux-23.1.0.zip \
  e53b1a96196095faedb7642cf64964f7fb9ad4a0c1f00dd2c172a3d9dcbafdfd zip
want game && fetch_zip lua-ls https://github.com/LuaLS/lua-language-server/releases/download/3.19.2/lua-language-server-3.19.2-linux-x64.tar.gz \
  93ad326b10f6c00911dd8c450fa098332dbd8f9f45d1052f5636a2d54479b947 tgz
if [ -z "$runtime_only" ] && want game && [ ! -x .tools/shader-ls/bin/shader-language-server ]; then
  mkdir -p .tools/shader-ls/bin
  curl -fsSL -o .tools/shader-ls/s.vsix https://github.com/antaalt/shader-validator/releases/download/v1.6.0/shader-validator-linux-x64.vsix
  echo "0ff5679108593b81055911f2b90a7b65cdd354e11792feb422d5daa42377a74f  .tools/shader-ls/s.vsix" | sha256sum -c -
  unzip -q -o .tools/shader-ls/s.vsix -d .tools/shader-ls/vsix
  cp .tools/shader-ls/vsix/extension/bin/linux-x64/* .tools/shader-ls/bin/
  cp .tools/shader-ls/vsix/extension/LICENSE* .tools/shader-ls/ 2>/dev/null || true
  rm -rf .tools/shader-ls/vsix .tools/shader-ls/s.vsix
  chmod +x .tools/shader-ls/bin/shader-language-server
fi
[ -z "$runtime_only" ] && want game && { [ -d .tools/blender-stubs/bpy-stubs ] || uv pip install -q --target .tools/blender-stubs "fake-bpy-module-5.0==20260730"; }
# PHP, through SolidLSP: PHPantom (MIT), one static binary that needs no PHP.
# It maps PHP repos; tools/modules.json names it to SolidLSP (ls_path), so
# SolidLSP downloads nothing.
if want php; then
  case "$(uname -m)" in
    x86_64) fetch_zip phpantom https://github.com/PHPantom-dev/phpantom_lsp/releases/download/1.1.0/phpantom_lsp-x86_64-unknown-linux-gnu.tar.gz \
      f374e72ebd51d5e991bb0e7e395ec3a49b3dc75f101e69e4743f908515e9d7e7 tgz ;;
    aarch64) fetch_zip phpantom https://github.com/PHPantom-dev/phpantom_lsp/releases/download/1.1.0/phpantom_lsp-aarch64-unknown-linux-gnu.tar.gz \
      888633fd40b9af4709338af7cc76a34e9096f4259812cd24911109af1d068c5f tgz ;;
    *) echo "fetch-tools: no PHPantom for $(uname -m), so PHP is not mapped" >&2 ;;
  esac
fi
# C# (Unity scripts, Godot C#, .NET): the .NET SDK, csharp-ls for live errors
# and scip-dotnet for the full map, as dotnet tools. Their homes and NuGet's
# package cache stay under .tools too.
if want csharp && [ ! -x .tools/dotnet/dotnet ]; then
  mkdir -p .tools/dotnet
  curl -fsSL -o .tools/dotnet/sdk.tgz https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.402/dotnet-sdk-10.0.402-linux-x64.tar.gz
  echo "1904a98dda2db34ba78ba3c4fb1b224455329af91c341d83547843c1839e112b04ae699ee92fa2449a8f62249196a938723078c0c60b9f65c88539d5687729c2  .tools/dotnet/sdk.tgz" | sha512sum -c -
  tar -xzf .tools/dotnet/sdk.tgz -C .tools/dotnet
  rm .tools/dotnet/sdk.tgz
fi
dotnet_tool() {   # name version
  [ -x ".tools/dotnet-tools/$1" ] && return 0
  DOTNET_ROOT=$PWD/.tools/dotnet DOTNET_CLI_HOME=$PWD/.tools/dotnet-home NUGET_PACKAGES=$PWD/.tools/nuget \
    DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 \
    .tools/dotnet/dotnet tool install "$1" --version "$2" --tool-path .tools/dotnet-tools ||
    { echo "fetch-tools: warning: $1 did not install, so C# maps and live C# errors are unavailable" \
           "(on a fresh Ubuntu, .NET needs libicu: sudo apt-get install -y libicu74)" >&2; return 0; }
}
if want csharp && [ -x .tools/dotnet/dotnet ]; then
  dotnet_tool csharp-ls 0.28.0
  dotnet_tool scip-dotnet 0.2.14
fi
if [ -z "$runtime_only" ]; then
  (cd tools && npm install --no-fund --no-audit --silent)
  # The lsp/ submodule (goose-lsp), if the clone was not recursive.
  git submodule update --init lsp
  echo "goose: $dir/goose"
fi
