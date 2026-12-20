{
  description = "pop-launcher plugin for the standard Unix password manager (pass)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Latest stable Rust; nixpkgs can lag a release behind.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system:
        let
          pkgs = import nixpkgs { inherit system; overlays = [ rust-overlay.overlays.default ]; };
          # Same toolchain rustup users get from rust-toolchain.toml.
          toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        in
        f pkgs toolchain);
    in
    {
      packages = forAll (pkgs: toolchain:
        let
          rustPlatform = pkgs.makeRustPlatform { cargo = toolchain; rustc = toolchain; };
        in
        {
          default = rustPlatform.buildRustPackage {
            pname = "pop-launcher-pass";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;
            postInstall = ''
              plugdir=$out/share/pop-launcher/plugins/pass
              install -Dm644 plugin.ron $plugdir/plugin.ron
              ln -s $out/bin/pop-launcher-pass $plugdir/pop-launcher-pass
            '';
            meta = {
              description = "pop-launcher plugin for pass, the standard Unix password manager";
              license = pkgs.lib.licenses.asl20;
              platforms = pkgs.lib.platforms.linux;
              mainProgram = "pop-launcher-pass";
            };
          };
        });

      devShells = forAll (pkgs: toolchain:
        let
          # rust-analyzer finds the std sources through the toolchain's rust-src.
          dev = [ toolchain pkgs.gnumake pkgs.jq pkgs.cargo-llvm-cov pkgs.cargo-deny pkgs.cargo-mutants pkgs.shellcheck ];
        in
        {
          default = pkgs.mkShell { packages = dev; };

          # The real tools the e2e suite drives (`make e2e`).
          e2e = pkgs.mkShell {
            packages = dev ++ [
              (pkgs.pass.withExtensions (e: [ e.pass-otp ]))
              pkgs.gnupg
              pkgs.oath-toolkit
              pkgs.dbus
              pkgs.pop-launcher
              # System suite: real clipboards, passage, git-backed stores.
              # Unwrapped: the wrapper runs sway under dbus-run-session, which
              # needs the host's /etc/dbus-1 (absent on CI runners).
              pkgs.sway-unwrapped
              pkgs.wl-clipboard
              pkgs.xvfb
              pkgs.xclip
              pkgs.passage
              pkgs.age
              pkgs.git
              # Performance ratchet: instruction and syscall counts.
              pkgs.valgrind
              pkgs.strace
            ];
          };
        });
    };
}
