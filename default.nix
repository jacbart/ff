{
  pkgs ? import <nixpkgs> { },
  rustVersion,
  self,
  version,
  pname,
  ...
}:
let
  inherit (pkgs) lib;
  # outputHashes = { "package-version" = "sha256-xxx"; };
  rustPlatform = pkgs.makeRustPlatform {
    cargo = rustVersion;
    rustc = rustVersion;
  };
in
rustPlatform.buildRustPackage {
  inherit pname version;
  src = lib.cleanSource self;
  cargoLock = {
    lockFile = ./Cargo.lock;
    # inherit outputHashes;
  };
  preBuild = ''
    export SOURCE_DATE_EPOCH=$(date +%s)
  '';
  meta = with lib; {
    description = "A small fuzzy finder for the terminal";
    homepage = "https://github.com/jacbart/ff";
    license = with licenses; [ mit ];
    maintainers = with maintainers; [ jacbart ];
    mainProgram = pname;
  };
}
