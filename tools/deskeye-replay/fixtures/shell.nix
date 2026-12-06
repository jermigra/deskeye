let
  flake = builtins.getFlake "git+file://${toString ../../..}";
  pkgs = import flake.inputs.nixpkgs { system = builtins.currentSystem; };
in
pkgs.mkShell {
  packages = [
    (pkgs.python3.withPackages (ps: [ ps.pillow ]))
    pkgs.ffmpeg-headless
  ];
}
