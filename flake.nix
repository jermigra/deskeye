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
                extraArgs = "--locked --workspace --all-targets"
                  + pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux " --features terminal-preview";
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
            ])
              ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
                pkgs.gtk4
                pkgs.vte-gtk4
                pkgs.python3
              ]
              ++ preCommit.enabledPackages;

            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
            PKG_CONFIG_PATH = pkgs.lib.makeSearchPath "lib/pkgconfig"
              ([ pkgs.opencv ]
                ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [ pkgs.gtk4.dev pkgs.vte-gtk4.dev ]);
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";

            shellHook =
              (pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath [
                  pkgs.opencv
                  pkgs.gtk4
                  pkgs.vte-gtk4
                  pkgs.glib
                  pkgs.pango
                  pkgs.cairo
                  pkgs.gdk-pixbuf
                ]}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
              '')
              + preCommit.shellHook;
          };
        });
    };
}
