# Usa el Rust aislado del proyecto: source env.sh
R='G:\Proyectos\BraveRust\.toolchain'
export RUSTUP_HOME="$R\\rustup" CARGO_HOME="$R\\cargo" AWS_LC_SYS_PREBUILT_NASM=1
export LIBCLANG_PATH="$R\\libclang"
# libclang 18 solo lee cabeceras para bindgen; el STL de MSVC 14.44 pide 19.
export BINDGEN_EXTRA_CLANG_ARGS="-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"
export PATH="/g/Proyectos/BraveRust/.toolchain/rustup/toolchains/1.100.1-x86_64-pc-windows-msvc/bin:$PATH"
