{
  description = "Homestead — single-binary SQLite Backend-as-a-Service built for apps and AI agents";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
    in
    {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          homestead = pkgs.rustPlatform.buildRustPackage {
            pname = "homestead";
            version = cargoToml.workspace.package.version;
            src = ./.;

            cargoLock = {
              lockFile = ./Cargo.lock;
            };

            nativeBuildInputs = [ pkgs.perl ];

            cargoBuildFlags = [ "-p" "homestead-cli" "--bin" "homestead" ];
            doCheck = false;

            meta = with pkgs.lib; {
              description = "Single-binary SQLite Backend-as-a-Service built for apps and AI agents";
              homepage = "https://myhomestead.dev";
              license = licenses.mit;
              mainProgram = "homestead";
              platforms = platforms.unix;
            };
          };
        in
        {
          inherit homestead;
          default = homestead;
        });

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.homestead}/bin/homestead";
        };
      });
    };
}
