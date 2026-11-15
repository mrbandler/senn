# The herd: everything Senn needs to know besides the hosts.
{
  senn.herd = {
    name = "fixture";
    operatorKeys = [
      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOperatorFixtureKeyOperatorFixtureKey0 operator"
    ];
    # State passphrase and the environment of OpenTofu (provider tokens).
    provision = {
      passphrase = "op://fixture/tofu/passphrase";
      env = {
        HCLOUD_TOKEN = "op://fixture/hetzner/token";
      };
    };
    # Key for nixos-anywhere to install with.
    install = {
      publicKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIInstallFixtureKeyInstallFixtureKey00 senn-install";
      privateKey = "op://fixture/install-key/private key";
    };
    # Secrets pushed to every host. Senn creates the auth key that a fresh host joins the
    # tailnet with, so it needs no secret.
    configure.secrets = { };
    # Senn manages the tailnet policy from this file and keeps MagicDNS on.
    tailnet.policy = ./tailnet/policy.hujson;
    # A Tailscale OAuth client with the scopes policy_file, dns (write), devices:core and
    # auth_keys (write); the last two with the tags of join.tags (default tag:server).
    tailnet.oauth = {
      clientId = "op://fixture/tailscale-admin/username";
      clientSecret = "op://fixture/tailscale-admin/credential";
    };
  };
}
