{
  description = "camerad: a camera driver that publishes frames on Zenoh";

  inputs = {
    # Same release as the machine builds.
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
  };

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forEachSystem = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # GStreamer headers and libraries for building. Rust itself comes from
      # rustup. nvarguscamerasrc only exists on a Jetson, so off the board
      # camerad builds but cannot capture.
      devShells = forEachSystem (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.pkg-config
            pkgs.gst_all_1.gstreamer
            pkgs.gst_all_1.gst-plugins-base
          ];
        };
      });
    };
}
