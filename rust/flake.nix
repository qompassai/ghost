{
  description = "Ghost Rust stack - development shell";

  inputs = {
    # Pinned to the same nixpkgs revision the ghost repo's
    # flake.lock records, so the devshell evaluates against
    # the host's toolchain of record.
    nixpkgs.url = "github:NixOS/nixpkgs/85dbfc7aaf52ecb755f87e577ddbe6dbbdbc1054";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      devShells = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            name = "ghost-rust-devshell";
            packages = with pkgs; [
              cargo
              clippy
              rustc
              rustfmt
            ];
          };
        });
    };
}
