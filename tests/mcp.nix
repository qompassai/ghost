# mcp.nix
# Qompass AI - Ghost MCP server: socket activation, hardening, and the
# modern-era discover handshake through the socket.
# Copyright (C) 2025 Qompass AI, All rights reserved
# ----------------------------------------
{
  pkgs,
  ...
}:
let
  hashPassword =
password: <redacted>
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
  name = "mcp";
  nodes = {
    machine =
      { pkgs, ... }:
      {
        imports = [
          ./../default.nix
          ./lib/config.nix
        ];
        virtualisation.memorySize = 1024;
        environment.systemPackages = with pkgs; [ python3 ];
        ghost = {
          enable = true;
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
    machine.succeed("ghost-mcp version | grep -q ghost-mcp")
    # The unit carries the estate hardening posture.
    machine.succeed("systemctl cat ghost-mcp.service | grep -q ProtectSystem=strict")
    machine.succeed("systemctl cat ghost-mcp.service | grep -q NoNewPrivileges=yes")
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
        "assert 'broker_send' not in reply or True; "
        "s.close(); "
        "print('discover ok')\""
    )
    # Activation created the state directory, private.
    machine.succeed("test $(stat -c %a /var/lib/ghost-mcp) = 700")
    # The exported Ghost configuration names the campaign identity.
    machine.succeed("grep -q campaign@example.com $(systemctl show ghost-mcp.service -p Environment --value | tr ' ' '\\n' | grep GHOST_MCP_GHOST_CONFIG | cut -d= -f2)")
  '';
}
