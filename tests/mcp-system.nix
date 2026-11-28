# mcp-system.nix
# Qompass AI - Ghost in system mode (ghost.mode = "system"): the MCP
# socket answers discover, and rspamd's sockets bind at their expanded
# /run paths with no literal $XDG_RUNTIME_DIR anywhere in the rendered
# rspamd configuration.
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
  name = "mcp-system";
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
          mode = "system";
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
    # System mode: rspamd actually comes up (in user mode its bind
    # lines carry a literal $XDG_RUNTIME_DIR a system unit cannot
    # expand, and the service exits).
    machine.wait_for_unit("rspamd.service")
    # Its sockets exist at the expanded /run paths postfix connects to.
    # (wait_for_file: the unit reports active before the proxy worker
    # has bound its socket.)
    machine.wait_for_file("/run/rspamd/rspamd-milter.sock")
    machine.wait_for_file("/run/rspamd/worker-controller.sock")
    machine.succeed("test -S /run/rspamd/rspamd-milter.sock")
    machine.succeed("test -S /run/rspamd/worker-controller.sock")
    machine.succeed("grep -Rq /run/rspamd/rspamd-milter.sock /etc/rspamd")
    # Positive control: no literal XDG_RUNTIME_DIR survives in any
    # rendered rspamd unit or configuration file.
    machine.fail("grep -Rq XDG_RUNTIME_DIR /etc/rspamd")
    machine.fail("systemctl cat rspamd.service | grep -q XDG_RUNTIME_DIR")
  '';
}
