{
  description = "DeskEye Rust and OpenCV development environment";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.git-hooks = {
    url = "github:cachix/git-hooks.nix";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, git-hooks, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forEachSystem = nixpkgs.lib.genAttrs systems;
    in
    {
      devShells = forEachSystem (system:
        let
          pkgs = import nixpkgs { inherit system; };
          preCommit = git-hooks.lib.${system}.run {
            src = ./.;
            package = pkgs.pre-commit;
            hooks.clippy = {
              enable = true;
              files = "\\.rs$|(^|/)Cargo\\.(toml|lock)$";
              settings = {
                offline = false;
                extraArgs = "--locked --workspace --all-targets";
                denyWarnings = true;
              };
            };
          };
        in
        {
          default = pkgs.mkShell {
            packages = (with pkgs; [
              cargo
              clang
              clippy
              opencv
              pkg-config
              rust-analyzer
              rustc
              rustfmt
              llvmPackages.libclang
            ]) ++ preCommit.enabledPackages;

            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            PKG_CONFIG_PATH = "${pkgs.opencv}/lib/pkgconfig";
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";

            shellHook =
              (pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath [ pkgs.opencv ]}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              '')
              + preCommit.shellHook;
          };
        });
    };
}
