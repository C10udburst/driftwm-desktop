{
  description = "driftwm-desktop: Modular, spatial desktop icons manager for DriftWM";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    let
      overlay = final: prev: {
        driftwm-desktop = final.rustPlatform.buildRustPackage {
          pname = "driftwm-desktop";
          version = "0.1.0";

          src = final.lib.cleanSourceWith {
            src = ./.;
            filter = path: type:
              (final.lib.cleanSourceFilter path type)
              && (baseNameOf path) != "target"
              && (baseNameOf path) != "result";
          };

          # `nix build` prints the real hash; keep the fake one until then.
          cargoHash = final.lib.fakeHash;

          nativeBuildInputs = [
            final.pkg-config
            final.gobject-introspection
            final.wrapGAppsHook4
          ];

          buildInputs = [
            final.gtk4
            final.librsvg
            final.hicolor-icon-theme
            final.adwaita-icon-theme
            final.xdg-utils
          ];

          # Display-backed tests are #[ignore]d and run inside ./debug.sh,
          # so `nix flake check` never wants a compositor.
          preCheck = ''
            export GDK_BACKEND=wayland
            export GTK_A11Y=none
          '';

          postInstall = ''
            mkdir -p $out/share/driftwm-desktop/locales
            cp -r assets/locales/. $out/share/driftwm-desktop/locales/
            cp assets/menu.default.toml $out/share/driftwm-desktop/
            wrapProgram $out/bin/driftwm-desktop --set GDK_BACKEND wayland
          '';

          meta = with final.lib; {
            description = "Modular, spatial desktop icons manager for DriftWM";
            license = licenses.gpl3Only;
            platforms = platforms.linux;
            mainProgram = "driftwm-desktop";
          };
        };
      };
    in
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; overlays = [ overlay ]; };

        checks = {
          fmt = pkgs.runCommand "driftwm-desktop-fmt" {
            nativeBuildInputs = [ pkgs.rustfmt ];
          } ''
            rustfmt --check --edition 2021 $(find ${./src} -name '*.rs')
            touch $out
          '';

          clippy = pkgs.driftwm-desktop.overrideAttrs (old: {
            name = "driftwm-desktop-clippy";
            doInstall = false;
            buildPhase = ''
              runHook preBuild
              cargo clippy --all-targets -- -D warnings
              runHook postBuild
            '';
          });

          test = pkgs.driftwm-desktop;
        };
      in
      {
        packages = {
          driftwm-desktop = pkgs.driftwm-desktop;
          default = pkgs.driftwm-desktop;
        };

        apps = {
          driftwm-desktop = flake-utils.lib.mkApp {
            drv = pkgs.driftwm-desktop;
            exePath = "/bin/driftwm-desktop";
          };
          default = self.apps.${system}.driftwm-desktop;
        };

        checks = checks;

        devShells.default = pkgs.mkShell {
          packages = [
            pkgs.rustc
            pkgs.cargo
            pkgs.clippy
            pkgs.rustfmt
            pkgs.pkg-config
            pkgs.gtk4
            pkgs.librsvg
            pkgs.hicolor-icon-theme
            pkgs.adwaita-icon-theme
            pkgs.gsettings-desktop-schemas
            pkgs.driftwm
            pkgs.weston
            pkgs.cargo-nextest
            pkgs.rust-analyzer
          ];
        };
      }
    ) // {
      overlays.default = overlay;

      nixosModules.default = { config, lib, pkgs, ... }:
        with lib;
        let
          cfg = config.services.driftwm-desktop;
        in
        {
          options.services.driftwm-desktop = {
            enable = mkEnableOption "DriftWM Desktop Icons";
            package = mkPackageOption pkgs "driftwm-desktop" {
              default = [ "driftwm-desktop" ];
            };
          };

          config = mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ];

            # driftwm owns its own config; we only note the rule icons need.
            warnings = [
              "driftwm-desktop: for draggable icons add `widget = \"movable\"` to the [[window_rules]] entry with app_id = \"driftwm.desktop\" in your driftwm config."
            ];
          };
        };
    };
}