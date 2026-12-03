{
  description = "wake-web: a PWA and JSON API for checking, waking and sleeping the machines wake knows about";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
        "x86_64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
    in
    {
      packages = forAllSystems (pkgs: rec {
        wake-web = pkgs.rustPlatform.buildRustPackage {
          pname = "wake-web";
          inherit (cargoToml.package) version;
          src = self;
          cargoLock = {
            lockFile = ./Cargo.lock;
            # wake is a git dependency pinned by commit in Cargo.lock.
            allowBuiltinFetchGit = true;
          };
          meta = {
            description = cargoToml.package.description;
            homepage = "https://github.com/dantebarbieri/wake-web";
            license = pkgs.lib.licenses.mit;
            mainProgram = "wake-web";
          };
        };
        default = wake-web;
      });

      overlays.default = final: _prev: {
        wake-web = self.packages.${final.stdenv.hostPlatform.system}.wake-web;
      };

      nixosModules.default = import ./nix/module.nix self;
      nixosModules.wake-web = self.nixosModules.default;

      formatter = forAllSystems (pkgs: pkgs.nixfmt-rfc-style);
    };
}
