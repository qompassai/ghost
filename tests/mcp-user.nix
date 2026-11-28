# mcp-user.nix
# Qompass AI - Ghost in user mode (the default; no ghost.mode set):
# the MCP socket answers discover, rspamd actually comes up, and the
# milter path postfix is configured to dial is the very socket rspamd
# bound - the user-mode rspamd/postfix contract, cured 2026-11-28
# (before the cure rspamd's bind lines carried a literal
# $XDG_RUNTIME_DIR, the daemon exited at config parse, and the socket
# postfix dialed was never bound).
# Copyright (C) 2025 Qompass AI, All rights reserved
# ----------------------------------------
{
  pkgs,
  ...
}:
let
  hashPassword = password:
    pkgs.runCommand "password-${password}-hashed"
      {
        buildInputs = [ pkgs.mkpasswd ];
        inherit password;
      }
      ''
        mkpasswd -sm bcrypt <<<"$password" > $out
      '';
  hashedPasswordFile = hashPassword "my-password";
in
{
  name = "mcp-user";
  nodes = {
    machine =
      { pkgs, ... }:
      {
        imports = [
          ./../default.nix
          ./lib/config.nix
        ];
        virtualisation.memorySize = 2048;
        environment.systemPackages = with pkgs; [ python3 ];
        ghost = {
          enable = true;
          # No mode: this test pins the DEFAULT (user mode).
          fqdn = "mail.example.com";
          domains = [ "example.com" ];
          localDnsResolver = false;
          loginAccounts = {
            "user1@example.com" = {
              hashedPasswordFile = hashedPasswordFile;
            };
            "campaign@example.com" = {
              hashedPasswordFile = hashedPasswordFile;
              aliases = [ "brokers@example.com" ];
            };
          };
          vmailGroupName = "vmail";
          vmailUID = 5000;
          indexDir = "/var/lib/dovecot/indices";
          enableImap = false;
          mcp = {
            enable = true;
            mailbox = "campaign@example.com";
          };
        };
      };
  };
  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("ghost-mcp.socket")
    # A discover call through the socket answers in the modern era only.
    machine.succeed(
        "python3 -c \""
        "import socket, json; "
        "s = socket.socket(socket.AF_UNIX); "
        "s.connect('/run/ghost-mcp/ghost-mcp.sock'); "
        "meta = {'io.modelcontextprotocol/protocolVersion': '2026-07-28', "
        "'io.modelcontextprotocol/clientInfo': {'name': 'vm-test', 'version': '0'}, "
        "'io.modelcontextprotocol/clientCapabilities': {}}; "
        "s.sendall((json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'server/discover', "
        "'params': {'_meta': meta}}) + '\\n').encode()); "
        "reply = s.recv(65536).decode(); "
        "assert '2026-07-28' in reply, reply; "
        "s.close(); "
        "print('discover ok')\""
    )
    # User mode, cured: rspamd comes up (before the cure its bind
    # lines carried a literal $XDG_RUNTIME_DIR a system unit cannot
    # expand, and the service exited at config parse).
    machine.wait_for_unit("rspamd.service")
    # Its sockets exist at the /run paths every consumer addresses.
    # (wait_for_file: the unit reports active before the proxy worker
    # has bound its socket.)
    machine.wait_for_file("/run/rspamd/rspamd-milter.sock")
    machine.wait_for_file("/run/rspamd/worker-controller.sock")
    machine.succeed("test -S /run/rspamd/rspamd-milter.sock")
    machine.succeed("test -S /run/rspamd/worker-controller.sock")
    machine.succeed("grep -Rq /run/rspamd/rspamd-milter.sock /etc/rspamd")
    # The contract itself, from inside the VM: take the exact path
    # postfix's rendered main.cf will dial and prove a live socket
    # answers there.
    machine.succeed(
        "python3 -c \""
        "import re, os, socket, stat; "
        "cf = open('/etc/postfix/main.cf').read(); "
        "m = re.search(r'^smtpd_milters\\s*=\\s*unix:(\\S+)', cf, re.M); "
        "assert m, 'no smtpd_milters in main.cf'; "
        "p = m.group(1); "
        "print('postfix dials', p); "
        "st = os.stat(p); "
        "assert stat.S_ISSOCK(st.st_mode), p + ' is not a socket'; "
        "s = socket.socket(socket.AF_UNIX); "
        "s.settimeout(5); "
        "s.connect(p); "
        "s.close(); "
        "print('milter socket live at the path postfix dials')\""
    )
    # Positive control: no literal XDG_RUNTIME_DIR survives in any
    # rendered rspamd unit or configuration file, in user mode too.
    machine.fail("grep -Rq XDG_RUNTIME_DIR /etc/rspamd")
    machine.fail("systemctl cat rspamd.service | grep -q XDG_RUNTIME_DIR")
  '';
}
