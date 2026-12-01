{
  description = "folio: keyboard-first notes in a GPU-rendered window";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      workspaceManifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);

      # The window opens these by name while it runs (dlopen), so the linker
      # never writes them into the program and NixOS has to be told where
      # they are: Wayland or X11 for the window, Vulkan or GL to draw in it.
      windowLibraries = pkgs.lib.makeLibraryPath [
        pkgs.wayland
        pkgs.libxkbcommon
        pkgs.vulkan-loader
        pkgs.libGL
        pkgs.libx11
        pkgs.libxcursor
        pkgs.libxi
        pkgs.libxrandr
      ];

      # What the build finds with pkg-config and links against: WebKitGTK for
      # the web view inside the window, OpenSSL for downloads over HTTPS.
      linkedLibraries = [
        pkgs.gtk3
        pkgs.webkitgtk_4_1
        pkgs.libsoup_3
        pkgs.openssl
      ];
    in
    {
      # `nix build` makes all three programs; `nix run` opens the window.
      packages.${system}.default = pkgs.rustPlatform.buildRustPackage {
        pname = "folio";
        version = workspaceManifest.workspace.package.version;
        # Only what cargo reads, so that a change to the README or to this
        # file does not compile everything again.
        src = pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./crates
          ];
        };
        cargoLock.lockFile = ./Cargo.lock;

        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = linkedLibraries;

        cargoTestFlags = [ "-p" "folio-core" "-p" "folio-editor" ];

        # After the usual fixup, which would strip a search path that no
        # linked library uses.
        postFixup = ''
          patchelf --add-rpath ${windowLibraries} $out/bin/folio-gui
          patchelf --add-rpath ${pkgs.lib.makeLibraryPath [ pkgs.wayland ]} $out/bin/folio-tui
        '';

        meta.mainProgram = "folio-gui";
      };

      # `nix develop`, then the cargo commands in the README.
      devShells.${system}.default = pkgs.mkShell {
        packages = [
          pkgs.cargo
          pkgs.rustc
          pkgs.clippy
          pkgs.rustfmt
          pkgs.pkg-config
        ];
        buildInputs = linkedLibraries;
        LD_LIBRARY_PATH = windowLibraries;
      };
    };
}
