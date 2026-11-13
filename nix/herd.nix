# Options for one Senn herd (one infra project), and the fields a host definition carries.
{ self, ... }:
{ config, lib, ... }:
let
  inherit (lib) mkOption types;
  cfg = config.senn.herd;
  ref = types.str; # a secret reference, resolved by the secrets backend
in
{
  options.senn.herd = {
    name = mkOption {
      type = types.str;
      description = "Herd name.";
    };
    operatorKeys = mkOption {
      type = types.listOf types.str;
      description = "SSH public keys allowed as root over the tailnet (break-glass and laptop deploys).";
    };
    secrets = {
      backend = mkOption {
        type = types.functionTo types.package;
        default = pkgs: self.packages.${pkgs.stdenv.hostPlatform.system}.senn-backend-onepassword;
        description = "Secrets backend program (protocol 1), per system.";
      };
      dir = mkOption {
        # Senn puts the path into a remote shell command without quotes.
        type = types.strMatching "^/[A-Za-z0-9._/-]+$";
        default = "/var/lib/senn/secrets";
        description = "Absolute directory on every host that holds the host secrets, one file per secret. Senn creates it with mode 0700. Only letters, digits, '.', '_', '-' and '/'.";
      };
    };
    ssh = {
      connectTimeout = mkOption {
        type = types.ints.positive;
        default = 5;
        description = "Seconds one SSH connection may take to connect and authenticate, for every SSH connection of Senn and of the tools it runs (nixos-anywhere, deploy-rs). It does not limit the session itself.";
      };
    };
    provision = {
      passphrase = mkOption {
        type = ref;
        description = "Secret reference to the state encryption passphrase (16+ characters).";
      };
      env = mkOption {
        type = types.attrsOf ref;
        default = { };
        description = "Environment for tofu: variable name -> secret reference (e.g. HCLOUD_TOKEN).";
      };
    };
    install = {
      publicKey = mkOption {
        type = types.str;
        description = "Install key, public half. Handed to provisioning so fresh machines accept the install.";
      };
      privateKey = mkOption {
        type = ref;
        description = "Secret reference to the install key's private half.";
      };
      timeout = mkOption {
        type = types.ints.positive;
        default = 180;
        description = "Seconds a fresh server may take before it accepts the install key. Covers only that wait, not the whole install.";
      };
      interval = mkOption {
        type = types.ints.positive;
        default = 10;
        description = "Seconds between tries of the install key while waiting.";
      };
    };
    join = {
      authKey = mkOption {
        type = ref;
        description = "Secret reference to the Tailscale auth key a fresh host joins the tailnet with. Pushed to every host as the file tailscale-authkey. It is a default of each host's secrets: a host's own secrets.tailscale-authkey overrides it, even when this is set with lib.mkForce, and lib.mkForce on the host's entry beats every other definition of it.";
      };
      tags = mkOption {
        type = types.listOf types.str;
        default = [ "tag:server" ];
        description = "Tailscale tags every host advertises.";
      };
      timeout = mkOption {
        type = types.ints.positive;
        default = 600;
        description = "Seconds a fresh host may take to reboot and join the tailnet after its install.";
      };
      interval = mkOption {
        type = types.ints.positive;
        default = 10;
        description = "Seconds between probes of a fresh host while waiting for it.";
      };
    };
    configure.secrets = mkOption {
      type = types.attrsOf ref;
      default = { };
      description = "Secrets pushed to every host: file name in secrets.dir -> secret reference. Each entry is a default of each host's secrets: a host's own secrets.<name> overrides it, even when the entry is set with lib.mkForce, and lib.mkForce on the host's entry beats every other definition of it.";
    };
    parallel = mkOption {
      type = types.nullOr types.ints.positive;
      default = null;
      description = "How many hosts Senn installs and configures at the same time. null means no limit.";
    };
    logs.keep = mkOption {
      type = types.ints.positive;
      default = 20;
      description = "How many log files Senn keeps in .senn/logs, the log of the current run included.";
    };
    tailnet = {
      policy = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = ''
          The tailnet policy file (HuJSON), kept in the herd repo. When set, Senn manages the
          tailnet's policy from it and keeps MagicDNS on. On the first apply, the current policy
          is imported, so put your existing policy into this file first. The Tailscale provider
          logs in with `tailnet.oauth`, which needs the scopes policy_file and dns (write).
        '';
      };
      oauth = mkOption {
        type = types.nullOr (
          types.submodule {
            options = {
              clientId = mkOption {
                type = ref;
                description = "Secret reference to the OAuth client ID.";
              };
              clientSecret = mkOption {
                type = ref;
                description = "Secret reference to the OAuth client secret.";
              };
            };
          }
        );
        default = null;
        description = ''
          A Tailscale OAuth client for Senn and the Tailscale provider. Senn removes the device
          of a host before it reinstalls the host and after it destroys it; that needs the scope
          devices:core. The tailnet policy (tailnet.policy) needs policy_file and dns (write).
          Required for tailnet.policy and for `senn apply`.
        '';
      };
    };
  };

  config.den.schema.host.imports = [
    (
      { lib, ... }:
      {
        options.provision = lib.mkOption {
          type = lib.types.attrs;
          description = "Where the machine comes from: the result of a preset.";
        };
        options.secrets = lib.mkOption {
          type = lib.types.attrsOf lib.types.str;
          default = { };
          description = "Secrets for this host: file name -> secret reference. Starts with join.authKey (as tailscale-authkey) and configure.secrets; an entry here overrides those.";
        };
        # Defaults, so a host's own entry wins and lib.mkForce on it beats all.
        # tailscale-authkey is the file nix/base.nix reads to join the tailnet.
        config.secrets = lib.mapAttrs (_: lib.mkDefault) (
          { tailscale-authkey = cfg.join.authKey; } // cfg.configure.secrets
        );
      }
    )
  ];
}
