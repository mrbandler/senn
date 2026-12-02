# Everything the CLI consumes: deploy nodes, the tofu config and the manifest.
{ inputs, ... }:
{ config, lib, ... }:
let
  cfg = config.senn.herd;
  hosts = lib.foldl' (acc: perSystem: acc // perSystem) { } (lib.attrValues config.den.hosts);
  # Both the tofu config and the manifest derive from this, so both fail without the client.
  generated =
    lib.throwIf (cfg.tailnet.policy != null && cfg.tailnet.oauth == null)
      "senn.herd.tailnet.policy needs senn.herd.tailnet.oauth"
      (
        import ./tofu.nix {
          inherit lib hosts;
          herd = cfg;
        }
      );
  # Checks the secret names of the host `name`. Senn checks them again before they reach a
  # shell, but only this check can name the host.
  checkSecrets =
    name:
    lib.mapAttrs (
      secret: reference:
      lib.throwIf (secret == "tailscale-authkey")
        "secret `${secret}` of host `${name}`: Senn writes this file itself at an install"
        (
          lib.throwIfNot (builtins.match "[a-z0-9-]+" secret != null)
            "secret `${secret}` of host `${name}`: use lowercase letters, digits and dashes"
            reference
        )
    );
  # The deploy-rs library with the binary from nixpkgs: cache.nixos.org has it, while the
  # flake's own build is compiled from source on every host. `activate.nixos` wraps
  # `final.deploy-rs.deploy-rs`, so the second overlay replaces only that binary.
  deployLib =
    system:
    let
      cached = inputs.nixpkgs.legacyPackages.${system}.deploy-rs;
      pkgs = inputs.nixpkgs.legacyPackages.${system}.appendOverlays [
        inputs.deploy-rs.overlays.default
        (_final: prev: { deploy-rs = prev.deploy-rs // { deploy-rs = cached; }; })
      ];
    in
    pkgs.deploy-rs.lib;
in
{
  # den derives flake-parts `systems` from this; its default (only the hosts' systems)
  # would leave no manifest for the operator's machine.
  den.systems = lib.mkDefault (import ./systems.nix);

  flake.deploy.nodes = lib.mapAttrs (name: host: {
    hostname = name; # MagicDNS name on the tailnet
    sshUser = "root";
    remoteBuild = true; # the operator's machine may not build Linux
    magicRollback = true;
    profiles.system = {
      user = "root";
      path = (deployLib host.system).activate.nixos config.flake.nixosConfigurations.${name};
    };
  }) hosts;

  perSystem =
    { pkgs, system, ... }:
    let
      tofu = pkgs.opentofu.withPlugins generated.nixpkgsProviders;
      core = pkgs.writeText "main.tf.json" (builtins.toJSON generated.config);
    in
    {
      packages.senn-core = core;

      packages.senn-manifest = pkgs.writeText "senn-manifest.json" (
        builtins.toJSON {
          herd = cfg.name;
          tools = {
            tofu = "${tofu}/bin/tofu";
            nixosAnywhere = "${pkgs.nixos-anywhere}/bin/nixos-anywhere";
            deploy = "${pkgs.deploy-rs}/bin/deploy";
            backend = lib.getExe (cfg.secrets.backend pkgs);
            ssh = "${pkgs.openssh}/bin/ssh";
            curl = "${pkgs.curl}/bin/curl";
            sshKeygen = "${pkgs.openssh}/bin/ssh-keygen";
          };
          core = "${core}";
          secrets = { inherit (cfg.secrets) dir; };
          ssh = { inherit (cfg.ssh) connectTimeout; };
          provision = {
            inherit (cfg.provision) passphrase;
            env =
              cfg.provision.env
              // lib.optionalAttrs (cfg.tailnet.policy != null) { # Only the policy needs tofu's Tailscale provider.
                TAILSCALE_OAUTH_CLIENT_ID = cfg.tailnet.oauth.clientId;
                TAILSCALE_OAUTH_CLIENT_SECRET = cfg.tailnet.oauth.clientSecret;
              };
          };
          install = { inherit (cfg.install) privateKey timeout interval; };
          join = { inherit (cfg.join) tags keyExpiry timeout interval; };
          tailnet = { inherit (cfg.tailnet) oauth; };
          logs = { inherit (cfg.logs) keep; };
          inherit (cfg) parallel;
          # The host schema in nix/herd.nix adds the herd-wide secrets to each host.
          hosts = lib.mapAttrs (name: host: { secrets = checkSecrets name host.secrets; }) hosts;
        }
      );

      checks.senn-core = pkgs.runCommand "senn-core-validate" { nativeBuildInputs = [ tofu ]; } ''
        export HOME=$TMPDIR
        cp ${core} main.tf.json
        tofu init -backend=false -input=false
        tofu validate
        touch $out
      '';
    };
}
