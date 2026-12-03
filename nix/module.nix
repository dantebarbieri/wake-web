self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.wake-web;
  inherit (lib)
    mkEnableOption
    mkIf
    mkOption
    optional
    optionals
    types
    ;
in
{
  options.services.wake-web = {
    enable = mkEnableOption "wake-web, the PWA and API to check, wake and sleep machines";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.wake-web;
      defaultText = lib.literalExpression "wake-web.packages.\${system}.wake-web";
      description = "The wake-web package to run.";
    };

    listen = mkOption {
      type = types.str;
      default = "127.0.0.1:8787";
      description = "Address to listen on. Keep it on loopback behind the reverse proxy.";
    };

    instance = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "calcifer";
      description = "Name of this host as shown in the app. Defaults to the hostname.";
    };

    fallbackUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://no-face.example.ts.net";
      description = "Base URL of the fallback backend the PWA uses when this one is unreachable.";
    };

    allowedOrigins = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [ "https://wake.danteb.com" ];
      description = "Origins allowed to call the API cross-origin. Same-origin requests are always allowed.";
    };

    requireRemoteUser = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Reject API requests that lack the authenticated-user header set by the
        auth proxy (Authelia's `Remote-User`).
      '';
    };

    userHeader = mkOption {
      type = types.str;
      default = "Remote-User";
      description = "Header carrying the authenticated user from the auth proxy.";
    };

    sshIdentity = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/lib/wake-web/id_ed25519";
      description = "SSH private key for uptime and sleep. Its public key must be authorized on each machine.";
    };

    wakeWait = mkOption {
      type = types.ints.positive;
      default = 180;
      description = "Seconds a wake waits for the machine to answer before reporting failure.";
    };

    iconsDir = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/lib/wake-web/icons";
      description = ''
        Directory of per-machine pictures: `<id>.{webp,png,jpg,jpeg,gif}` and,
        optionally, `<id>-asleep.<ext>`. It must be readable by the service user.
      '';
    };

    ipmitool = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Put ipmitool on the service's path so wakes can power machines on
        through their BMC. Set `WAKE_IPMI_USER` and `IPMI_PASSWORD` in
        `environmentFile`.
      '';
    };

    demo = mkOption {
      type = types.bool;
      default = false;
      description = "Serve an in-memory demo house instead of the real machines.";
    };

    environmentFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      description = "File with extra `WAKE_WEB_*` environment variables (systemd EnvironmentFile).";
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Extra command-line arguments for wake-web.";
    };

    user = mkOption {
      type = types.str;
      default = "wake-web";
      description = ''
        User to run as. The default `wake-web` user is created automatically;
        set another existing user to reuse its SSH configuration.
      '';
    };

    group = mkOption {
      type = types.str;
      default = "wake-web";
      description = "Group to run as. The default `wake-web` group is created automatically.";
    };
  };

  config = mkIf cfg.enable {
    users.users = mkIf (cfg.user == "wake-web") {
      wake-web = {
        isSystemUser = true;
        group = cfg.group;
        home = "/var/lib/wake-web";
        description = "wake-web service user";
      };
    };
    users.groups = mkIf (cfg.group == "wake-web") { wake-web = { }; };

    systemd.services.wake-web = {
      description = "wake-web: check, wake and sleep machines";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      path = [ pkgs.openssh ] ++ optional cfg.ipmitool pkgs.ipmitool;

      environment =
        {
          WAKE_WEB_LISTEN = cfg.listen;
          WAKE_WEB_USER_HEADER = cfg.userHeader;
          WAKE_WEB_WAKE_WAIT = toString cfg.wakeWait;
          RUST_LOG = lib.mkDefault "info";
        }
        # ssh keeps known_hosts under $HOME; give the service user a writable one.
        // lib.optionalAttrs (cfg.user == "wake-web") { HOME = "/var/lib/wake-web"; }
        // lib.optionalAttrs (cfg.instance != null) { WAKE_WEB_INSTANCE = cfg.instance; }
        // lib.optionalAttrs (cfg.fallbackUrl != null) { WAKE_WEB_FALLBACK_URL = cfg.fallbackUrl; }
        // lib.optionalAttrs (cfg.allowedOrigins != [ ]) {
          WAKE_WEB_ALLOWED_ORIGINS = lib.concatStringsSep "," cfg.allowedOrigins;
        }
        // lib.optionalAttrs (cfg.sshIdentity != null) { WAKE_WEB_SSH_IDENTITY = cfg.sshIdentity; }
        // lib.optionalAttrs (cfg.iconsDir != null) { WAKE_WEB_ICONS_DIR = cfg.iconsDir; };

      serviceConfig = {
        ExecStart = lib.escapeShellArgs (
          [ (lib.getExe cfg.package) ]
          ++ optional cfg.requireRemoteUser "--require-remote-user"
          ++ optional cfg.demo "--demo"
          ++ cfg.extraArgs
        );
        EnvironmentFile = optionals (cfg.environmentFile != null) [ cfg.environmentFile ];
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = "wake-web";
        StateDirectoryMode = "0700";
        WorkingDirectory = "/var/lib/wake-web";
        Restart = "on-failure";
        RestartSec = 5;

        NoNewPrivileges = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectSystem = "strict";
        ProtectHome = "read-only";
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
          # Listing interface MACs (to recognize this machine) uses netlink.
          "AF_NETLINK"
        ];
      };
    };
  };
}
