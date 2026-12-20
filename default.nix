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
  # Ship the shell/tmux integrations next to the binaries so a Nix consumer can
  # source them by store path instead of re-deriving the widgets:
  #   source ${"\${ff}"}/share/ff/ff-nav.zsh
  # See docs/WORKFLOW.md. These are data files; the 1 MiB budget in flake.nix
  # measures $out/bin/ff only, so they cost the binary nothing.
  postInstall = ''
    install -Dm644 -t $out/share/ff \
      shell/ff-nav.zsh shell/ff-history.zsh \
      shell/ff-nav.bash shell/ff-history.bash \
      shell/ff-nav.fish shell/ff-history.fish \
      shell/ff-nav.nu shell/ff-history.nu \
      shell/ff.tmux
    install -Dm644 -t $out/share/ff docs/preview.example.toml
  '';
  meta = with lib; {
    description = "A small fuzzy finder for the terminal";
    homepage = "https://github.com/jacbart/ff";
    license = with licenses; [ mit ];
    maintainers = with maintainers; [ jacbart ];
    mainProgram = pname;
  };
}
