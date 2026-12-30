# NOTICE

本产品 DeskMat 以源码可见、保留所有权利的专有许可发布（见根目录 `LICENSE`）。本文件列出本产品构建所依赖的第三方组件及其许可证归属；第三方组件按各自原始许可证提供，保留其署名与许可声明。

- 生成口径：由 Cargo.lock 经 `cargo metadata` 解析，仅列第三方 crate，不含本仓自身 crate。
- 许可证表达式为 crates.io 原始标注；`MIT OR Apache-2.0` 类双选许可表示可任选其一。
- 许可证扫描门禁见 `cargo deny check`（`deny.toml`）；新增第三方依赖须先过许可证核查。

## 第三方组件清单

### (Apache-2.0 OR MIT) AND BSD-3-Clause

- `encoding_rs` 0.8.44

### (MIT OR Apache-2.0) AND Unicode-3.0

- `unicode-ident` 1.0.27

### Apache-2.0

- `witx` 0.9.1

### Apache-2.0 / MIT

- `fnv` 1.0.7

### Apache-2.0 OR MIT

- `addr2line` 0.26.1
- `equivalent` 1.0.3
- `idna_adapter` 1.2.2
- `indexmap` 2.15.0
- `multiversion_no_op` 1.0.0
- `object` 0.40.0
- `pin-project-lite` 0.2.19
- `rustc-hash` 2.1.5
- `utf_types` 1.0.0
- `utf8_iter` 1.1.0

### Apache-2.0 WITH LLVM-exception

- `cranelift-assembler-x64` 0.139.1
- `cranelift-assembler-x64-meta` 0.139.1
- `cranelift-bforest` 0.139.1
- `cranelift-bitset` 0.139.1
- `cranelift-codegen` 0.139.1
- `cranelift-codegen-meta` 0.139.1
- `cranelift-codegen-shared` 0.139.1
- `cranelift-control` 0.139.1
- `cranelift-entity` 0.139.1
- `cranelift-frontend` 0.139.1
- `cranelift-isle` 0.139.1
- `cranelift-native` 0.139.1
- `cranelift-srcgen` 0.139.1
- `pulley-interpreter` 52.0.1
- `pulley-macros` 52.0.1
- `regalloc2` 0.15.4
- `target-lexicon` 0.13.6
- `wasmtime` 52.0.1
- `wasmtime-environ` 52.0.1
- `wasmtime-internal-component-macro` 52.0.1
- `wasmtime-internal-component-util` 52.0.1
- `wasmtime-internal-core` 52.0.1
- `wasmtime-internal-cranelift` 52.0.1
- `wasmtime-internal-fiber` 52.0.1
- `wasmtime-internal-jit-debug` 52.0.1
- `wasmtime-internal-jit-icache-coherence` 52.0.1
- `wasmtime-internal-unwinder` 52.0.1
- `wasmtime-internal-versioned-export-macros` 52.0.1
- `wasmtime-internal-wit-bindgen` 52.0.1
- `wasmtime-wasi` 52.0.1
- `wasmtime-wasi-io` 52.0.1
- `wast` 35.0.2
- `wiggle` 52.0.1
- `wiggle-generate` 52.0.1
- `wiggle-macro` 52.0.1

### Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT

- `linux-raw-sys` 0.12.1
- `rustix` 1.1.7
- `rustix-linux-procfs` 0.1.1
- `wasi` 0.11.1+wasi-snapshot-preview1
- `wasm-encoder` 0.264.0
- `wasm-metadata` 0.264.0
- `wasmparser` 0.264.0
- `wasmprinter` 0.264.0
- `wast` 264.0.0
- `wat` 1.264.0
- `wit-component` 0.264.0
- `wit-parser` 0.264.0

### BSD-2-Clause OR MIT OR Apache-2.0

- `mach2` 0.6.0

### MIT

- `bytes` 1.12.2
- `generic-array` 0.14.7
- `libm` 0.2.16
- `matchers` 0.2.0
- `mio` 1.2.6
- `nu-ansi-term` 0.50.3
- `sharded-slab` 0.1.7
- `slab` 0.4.12
- `synstructure` 0.14.0
- `tokio` 1.55.1
- `tracing` 0.1.45
- `tracing-attributes` 0.1.32
- `tracing-core` 0.1.37
- `tracing-log` 0.2.0
- `tracing-serde` 0.2.1
- `tracing-subscriber` 0.3.24
- `valuable` 0.1.1
- `zmij` 1.0.23

### MIT OR Apache-2.0

- `allocator-api2` 0.2.22
- `anyhow` 1.0.105
- `arbitrary` 1.5.0
- `async-trait` 0.1.95
- `bitflags` 2.13.2
- `block-buffer` 0.10.4
- `bumpalo` 3.20.4
- `cc` 1.16.0
- `cfg-if` 1.0.5
- `chacha20` 0.10.2
- `cobs` 0.3.0
- `cpp_demangle` 0.5.1
- `cpufeatures` 0.2.17 / 0.3.2
- `crc32fast` 1.5.6
- `crypto-common` 0.1.7
- `deranged` 0.5.9
- `digest` 0.10.7
- `displaydoc` 0.2.7
- `either` 1.19.0
- `embedded-io` 0.4.0 / 0.6.1
- `errno` 0.3.15
- `find-msvc-tools` 0.1.18
- `form_urlencoded` 1.2.3
- `futures` 0.3.34
- `futures-channel` 0.3.34
- `futures-core` 0.3.34
- `futures-io` 0.3.34
- `futures-sink` 0.3.34
- `futures-task` 0.3.34
- `futures-util` 0.3.34
- `getrandom` 0.4.4
- `gimli` 0.33.0
- `hashbrown` 0.16.1 / 0.17.2
- `heck` 0.5.0
- `idna` 1.1.0
- `itertools` 0.14.0
- `itoa` 1.0.19
- `lazy_static` 1.5.1
- `leb128` 0.2.7
- `leb128fmt` 0.1.0
- `libc` 0.2.192
- `log` 0.4.35
- `memfd` 0.6.6
- `num-conv` 0.2.2
- `once_cell` 1.21.4
- `percent-encoding` 2.3.2
- `postcard` 1.2.0
- `powerfmt` 0.2.1
- `proc-macro2` 1.0.108
- `quote` 1.0.47
- `rand` 0.10.5
- `rand_core` 0.10.1
- `regex-automata` 0.4.19
- `regex-syntax` 0.8.12
- `rustversion` 1.0.23
- `scopeguard` 1.2.0
- `semver` 1.0.28
- `serde` 1.0.230
- `serde_core` 1.0.230
- `serde_derive` 1.0.230
- `serde_json` 1.0.157
- `sha2` 0.10.9
- `shlex` 2.0.1
- `simdutf8` 0.1.5
- `smallvec` 1.16.7
- `socket2` 0.6.7
- `stable_deref_trait` 1.2.1
- `syn` 2.0.119 / 3.0.10
- `thiserror` 1.0.69 / 2.0.24
- `thiserror-impl` 1.0.69 / 2.0.24
- `thread_local` 1.1.10
- `time` 0.3.55
- `time-core` 0.1.9
- `time-macros` 0.2.32
- `typenum` 1.20.1
- `unicode-width` 0.2.3
- `url` 2.5.9
- `windows` 0.58.0
- `windows_aarch64_gnullvm` 0.52.6
- `windows_aarch64_msvc` 0.52.6
- `windows_i686_gnu` 0.52.6
- `windows_i686_gnullvm` 0.52.6
- `windows_i686_msvc` 0.52.6
- `windows_x86_64_gnu` 0.52.6
- `windows_x86_64_gnullvm` 0.52.6
- `windows_x86_64_msvc` 0.52.6
- `windows-core` 0.58.0
- `windows-implement` 0.58.0
- `windows-interface` 0.58.0
- `windows-link` 0.2.1 / 0.101.0
- `windows-result` 0.2.0
- `windows-strings` 0.1.0
- `windows-sys` 0.61.2
- `windows-targets` 0.52.6

### MIT OR Apache-2.0 OR LGPL-2.1-or-later

- `r-efi` 7.2.0

### MIT/Apache-2.0

- `core_detect` 1.0.0
- `id-arena` 2.3.0
- `rustc-demangle` 0.1.28
- `version_check` 0.9.5

### Unicode-3.0

- `icu_collections` 2.4.0
- `icu_locale_core` 2.4.0
- `icu_normalizer` 2.4.0
- `icu_normalizer_data` 2.4.0
- `icu_properties` 2.4.0
- `icu_properties_data` 2.4.0
- `icu_provider` 2.4.0
- `litemap` 0.8.3
- `potential_utf` 0.1.6
- `tinystr` 0.8.5
- `writeable` 0.6.4
- `yoke` 0.8.4
- `yoke-derive` 0.8.4
- `zerofrom` 0.1.8
- `zerofrom-derive` 0.1.8
- `zerotrie` 0.2.5
- `zerovec` 0.11.9
- `zerovec-derive` 0.11.7

### Unlicense OR MIT

- `aho-corasick` 1.1.5
- `memchr` 2.8.4
- `termcolor` 1.4.1
- `winapi-util` 0.1.11

### Zlib

- `foldhash` 0.2.0

## 许可证说明

- **MIT / Apache-2.0 / ISC / BSD / Unicode-3.0 / Unlicense / Zlib**：宽松许可证，可被本专有许可吸收，须保留署名与许可声明。
- **Apache-2.0 WITH LLVM-exception**：LLVM 例外条款，允许静态链接与分发，保留其署名与免责声明。
- **LGPL-2.1-or-later**：仅 `r-efi` 为多许可证可选项（另提供 MIT / Apache-2.0），取用宽松分支，不引入强制 copyleft 传染。

