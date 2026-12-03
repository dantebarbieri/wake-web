# Example: calcifer (NixOS) via the flake module.
#
#   inputs.wake-web.url = "github:dantebarbieri/wake-web";
#   imports = [ inputs.wake-web.nixosModules.default ];
{
  services.wake-web = {
    enable = true;
    listen = "127.0.0.1:8787";
    instance = "calcifer";
    # Behind Nginx Proxy Manager + Authelia; NPM must forward Authelia's Remote-User.
    requireRemoteUser = true;
    # Where the PWA goes when calcifer is down (only reachable on the tailnet).
    fallbackUrl = "https://no-face.tail6bd558.ts.net";
    # Key generated into the service's StateDirectory.
    sshIdentity = "/var/lib/wake-web/id_ed25519";
  };
}
