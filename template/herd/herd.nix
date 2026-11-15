# The herd: everything Senn needs to know besides the hosts.
# Values starting with op:// are 1Password references, resolved at apply time.
{
  senn.herd = {
    name = "my-herd";
    operatorKeys = [ "<your SSH public key>" ];
    # State passphrase and the environment of OpenTofu (provider tokens).
    provision = {
      passphrase = "op://senn-infra/tofu/password";
      env = {
        HCLOUD_TOKEN = "op://senn-infra/hetzner/credential";
      };
    };
    # Key for nixos-anywhere to install with.
    install = {
      publicKey = "<public key of the install-key item>";
      privateKey = "op://senn-infra/install-key/private key?ssh-format=openssh";
    };
    # Secrets pushed to every host. Senn creates the auth key that a fresh host joins the
    # tailnet with, so it needs no secret.
    configure.secrets = { };
    # Senn manages the tailnet policy from this file and keeps MagicDNS on.
    tailnet.policy = ./tailnet/policy.hujson;
    # A Tailscale OAuth client with the scopes policy_file, dns (write), devices:core and
    # auth_keys (write); the last two with the tags of join.tags (default tag:server).
    tailnet.oauth = {
      clientId = "op://senn-infra/tailscale-admin/username";
      clientSecret = "op://senn-infra/tailscale-admin/credential";
    };
  };
}
