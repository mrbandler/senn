# Running Senn

Senn has three commands:

```sh
senn plan     # show what would change, change nothing
senn apply    # create, install and configure every host
senn deploy   # push secrets and deploy NixOS configurations, without OpenTofu
```

`senn deploy cloud-a` works on one host. The flag `--herd <path>` points Senn at a herd
other than the current directory.

## What you see

Senn first prints one line with the command, the herd and the log file of this run:

```text
senn apply · herd /home/me/infra · log /home/me/infra/.senn/logs/2026-10-29T09-30-12.345Z-apply.log
```

Then it works in steps. A step is one line on a terminal:

| Step        | What it does                                                            |
| ----------- | ----------------------------------------------------------------------- |
| `Evaluate`  | Builds the manifest of the herd with Nix.                               |
| `Plan`      | Plans the core root with OpenTofu.                                      |
| `Provision` | Applies that plan with OpenTofu.                                        |
| `Cleanup`   | Removes what a destroyed host leaves behind.                            |
| `Install`   | Installs NixOS on a host that is not on the tailnet.                    |
| `Join`      | Waits for a freshly installed host to join the tailnet.                 |
| `Configure` | Pushes the secrets of a host and deploys its configuration (deploy-rs). |

Evaluate, Plan and Provision run once for the herd. Cleanup runs once for each destroyed
host. After them, every host runs its own pipeline: Install, Join, then Configure. The hosts
run at the same time. A host that is already installed skips Join and shows
`already installed`.

The herd options follow the steps: `senn.herd.provision` (state passphrase and OpenTofu
environment) belongs to Provision, `install` (install key and its wait) to Install, `join`
(tags, auth key expiry and waits) to Join and `configure` (secrets for every host) to
Configure. `tailnet` (policy and OAuth client) is the tailnet itself, used by Provision,
Install and Cleanup. `secrets` holds the secrets backend and `secrets.dir`, the directory
on every host that holds its secrets (default `/var/lib/senn/secrets`). `ssh` holds
`ssh.connectTimeout`, see Timeouts. `parallel` sets how many host pipelines run at the same
time (default `null`, no limit). The manifest that `Evaluate` builds uses the same names.

Every host gets every entry of `configure.secrets`, as defaults of the host's own `secrets`.
An entry in the host's `secrets` overrides them, and `lib.mkForce` on a host's entry beats
every other definition of that entry:

```nix
den.hosts.x86_64-linux.cloud-a.secrets.api-token = "op://senn-infra/api/cloud-a";
```

Senn creates the auth key that a fresh host joins the tailnet with, one key for each
install. The key is single use and preauthorized, carries the tags of `join.tags` and
expires after `join.keyExpiry` seconds (default `86400`, one day) if no device uses it.
Senn writes it to the file `tailscale-authkey`, so a host must not have a secret with
that name. After the join the key is used up, so the copy on the host gives nothing away.

Steps that have not started yet show a dot. A running step shows a spinner, the time and the
last five lines of its tool. A finished step prints one line with its time and, for most
steps, a short result:

```text
✓ Plan         0 to add, 0 to change, 0 to destroy  14s
✓ Install     cloud-a already installed  3s
✓ Configure   cloud-a  1m02s
```

A failed step prints `✗`, its last 20 lines, its error as a diagnostic (code, message, causes
and help, the same way Senn prints the error that ends a run) and the path of the log:

```text
✗ Join        cloud-b  10m00s
  │ ...
senn::not_on_tailnet

  × `cloud-b` did not come up on the tailnet
  help: the install finished, but the host never answered over the tailnet;
        open its provider console and check that it booted and that tailscaled
        joined
  log: /home/me/infra/.senn/logs/2026-11-11T13-50-03.123Z-apply.log
```

A failed host stops only its own pipeline. The other hosts finish. At the end Senn prints
`host(s) failed: cloud-b, cloud-c`. The diagnostic is `senn::hosts_failed`.

| Exit code | Meaning                                                                                                                        |
| --------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `0`       | Everything worked.                                                                                                             |
| `1`       | Something failed, or you declined the plan. Steps that finished before the failure stay done; a declined plan changes nothing. |
| `130`     | You pressed Ctrl-C.                                                                                                            |

On Ctrl-C Senn stops all its child processes and prints
`interrupted; deploy-rs rolls back an unconfirmed activation`. There is one exception:
Senn does not kill `tofu apply` in Provision. The Ctrl-C reaches tofu as well, and tofu
stops on its own and saves its state. Senn prints
`waiting for tofu apply to stop; Ctrl-C again to exit at once` and keeps reading the
output of tofu until it ends. Then Senn exits with 130. A second Ctrl-C exits at once, but
tofu may then end before it saves its state. A killed apply could leave servers that no
state knows about.

At the prompt `Apply these changes?` nothing runs yet, so Ctrl-C exits with 130 at once.
Nothing is changed.

Senn runs every tool without input. A tool that asks a question, for example SSH for a host key
or a password, fails at once instead of waiting.

## Plain output and CI

Without a terminal, for example in CI or a pipe, Senn prints every line of every tool. You
can force this on a terminal with `--plain`:

```sh
senn --plain apply --yes
```

Each line starts with the step it belongs to:

```text
▶ install cloud-b
[install cloud-b] ### Installing NixOS ###
✓ install cloud-b (6m12s) installed
✗ join cloud-b (10m00s)
senn::not_on_tailnet

  × `cloud-b` did not come up on the tailnet
  help: the install finished, but the host never answered over the tailnet;
        open its provider console and check that it booted and that tailscaled
        joined
```

The log file holds the same diagnostic as plain text, each line with its time and step.

`apply` asks `Apply these changes? [y/N]` before it changes anything, also without a
terminal. It reads the answer from stdin, and only `y` means yes. In CI pass `--yes`:

```sh
senn apply --yes
```

## The plan

The plan shows one line per resource that changes:

```text
  + create   hcloud_server.cloud-b     cx23, nbg1, ubuntu-24.04
  ~ update   tailscale_acl.tailnet
      acl
          "tagOwners": {"tag:server": ["autogroup:admin"]},
        + // a new comment
  - destroy  hcloud_server.cloud-c     ⚠ deletes the server and its disk
```

A create shows its server type, location and image. A destroy or a replace shows a warning.
An update lists each attribute it changes: a short value as `old → new`, a text
on several lines as its changed lines with two lines of context. The Plan step itself
ends with the counts, for example `1 to add, 1 to change, 1 to destroy`. A plan without
changes prints only the counts, and `apply` then asks nothing and skips Provision.

`apply` needs `senn.herd.tailnet.oauth` (see [Tailnet credentials](#tailnet-credentials)).
Without it, `apply` fails with `senn::tailnet_oauth_missing` before the plan, so nothing is
changed.

To see the complete OpenTofu plan as well, add `--diff` to `plan` or `apply`:

```sh
senn plan --diff
```

## The log

Every run writes a log to `.senn/logs/<time>-<command>.log` in the herd, for example
`2026-10-29T09-30-12.345Z-apply.log`. The log holds every line of every tool, with a time and
its step, even those the terminal does not show. Senn creates it with mode `0600`, so only you
can read it. Once the herd is loaded, Senn keeps the newest 20 logs and deletes the rest. Set
`senn.herd.logs.keep` for a different number.

The template ignores `.senn/` in Git. Keep it that way.

Senn logs its own work with `tracing` into the same file. The default shows almost nothing.
Set `RUST_LOG` for more:

```sh
RUST_LOG=debug senn apply
```

## Tailnet credentials

Senn removes the Tailscale device of a host before it reinstalls the host, and after it
destroys the host. Without that, the new host would join as `cloud-b-1` and the old device
would stay. Senn also creates the auth key of each install. For this Senn needs an OAuth
client of your tailnet in `senn.herd.tailnet.oauth`:

```nix
senn.herd.tailnet.oauth = {
  clientId = "op://senn-infra/tailscale/client-id";
  clientSecret = "op://senn-infra/tailscale/client-secret";
};
```

Both values are secret references. Senn passes them to the OpenTofu provider of Tailscale
as `TAILSCALE_OAUTH_CLIENT_ID` and `TAILSCALE_OAUTH_CLIENT_SECRET`.

If your herd sets these two variables in `senn.herd.tofu.env`, move them to
`senn.herd.tailnet.oauth`:

```nix
# Before
senn.herd.tofu.env = {
  HCLOUD_TOKEN = "op://senn-infra/hetzner/token";
  TAILSCALE_OAUTH_CLIENT_ID = "op://senn-infra/tailscale/client-id";
  TAILSCALE_OAUTH_CLIENT_SECRET = "op://senn-infra/tailscale/client-secret";
};

# After
senn.herd.provision.env.HCLOUD_TOKEN = "op://senn-infra/hetzner/token";
senn.herd.tailnet.oauth = {
  clientId = "op://senn-infra/tailscale/client-id";
  clientSecret = "op://senn-infra/tailscale/client-secret";
};
```

If your herd sets `senn.herd.join.authKey` or `hostSecrets.tailscale-authkey`, remove it.
Senn creates the auth key itself now, and you can delete the old key in the Tailscale admin
console.

If your herd comes from v0.3.0, rename these options too:

- `installKey` to `install`
- `tofu` to `provision`
- `hostSecrets` to `configure.secrets`
- `tailnet.tags` to `join.tags`

The OAuth client needs these scopes:

| Scope         | Used for                                                          |
| ------------- | ----------------------------------------------------------------- |
| `policy_file` | The tailnet policy (`senn.herd.tailnet.policy`).                  |
| `dns` (write) | The tailnet policy, which keeps MagicDNS on.                      |
| `devices:core` | Removing devices on a reinstall and a destroy (write).           |
| `auth_keys`   | Creating the auth key of each install (write).                    |

Give `devices:core` and `auth_keys` the tags of `senn.herd.join.tags` (default
`tag:server`). A key that the client creates can only carry these tags.

The OpenTofu provider of Tailscale uses the same client. `senn apply` always needs it,
because a host can need an install that the plan does not show (a replaced server, or a
host that is down). `senn plan` and `senn deploy` work without it, unless you set
`senn.herd.tailnet.policy`.

Three errors point here:

- `senn::tailnet_oauth_missing`: you ran `senn apply`, but the herd sets no
  `senn.herd.tailnet.oauth`. This fails at once, before the plan, so nothing is changed.
- `senn::tailnet_scope`: Tailscale refused the client. Give it the scopes `devices:core`
  and `auth_keys`, with the tags of `senn.herd.join.tags`.
- `senn::cleanup_failed`: the Cleanup of a destroyed host failed. The host is gone, so a
  later run does not clean up again. Do it by hand: remove the device of the host in the
  Tailscale admin console and run `ssh-keygen -R cloud-c -f .known_hosts`.

Senn removes only devices that belong to the host. Their name is the host name or the host
name with a number, such as `cloud-b-1`, and they carry the tags of the herd. A device
named like another host of the herd stays: removing `web` keeps `web-2` if the herd has a
host `web-2`.

## Host keys

Senn connects to hosts over SSH on the tailnet to probe them, push secrets and deploy. It
trusts only the file `.known_hosts` in the root of the herd, not `~/.ssh/known_hosts`.
Senn records the key of a host on the first connection. A key that changes later is an
error. That is the protection against a different machine answering under the name of a
host.

Commit `.known_hosts` with the rest of the herd. Then every machine that runs Senn trusts
the same keys.

A reinstall gives a host a new key. Before a reinstall Senn removes the old key of the host
from `.known_hosts` with `ssh-keygen -R`, and after the install it records the new key. A
destroy removes the key of the host as well. Look at the change in `git diff .known_hosts`
and commit it.

A reinstall begins when a host is not on the tailnet. Senn first checks that the server
accepts the install key. If it does not, for example because the host is installed but
`tailscaled` is down, Senn fails with `senn::install_key_refused` and removes neither the
device nor the key. Check the host, or reset it into the rescue system to reinstall it.

The install system itself is new each time. Senn connects to it over the public network
without known hosts.

## Timeouts

Senn waits for a fresh host after it creates or reinstalls it. You can change the waits in
the herd, in seconds. All values must be positive. Here are the defaults.

```nix
senn.herd.ssh.connectTimeout = 5;
senn.herd.install = {
  timeout = 180;
  interval = 10;
};
senn.herd.join = {
  timeout = 600;
  interval = 10;
};
```

- `ssh.connectTimeout`: how long one SSH connection may take to connect and authenticate.
  It applies to every SSH connection, also those of nixos-anywhere and deploy-rs. It does
  not limit a long install or deploy.
- `install.timeout`: how long a fresh server may take before it accepts the install key.
- `install.interval`: how often Senn tries the install key while it waits.
- `join.timeout`: how long a fresh host may take to reboot and join the tailnet
  after its install.
- `join.interval`: how often Senn probes a fresh host while it waits.
