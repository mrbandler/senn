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
    # Auth key for hosts joining the tailnet; tags, timeout and interval are optional.
    join = {
      authKey = "op://senn-infra/tailscale/credential";
    };
    # Secrets pushed to every host, besides the auth key.
    configure.secrets = { };
    # Senn manages the tailnet policy from this file and keeps MagicDNS on.
    tailnet.policy = ./tailnet/policy.hujson;
    # A Tailscale OAuth client with the scopes policy_file, dns (write) and devices:core.
    tailnet.oauth = {
      clientId = "op://senn-infra/tailscale-admin/username";
      clientSecret = "op://senn-infra/tailscale-admin/credential";
    };
  };
}
