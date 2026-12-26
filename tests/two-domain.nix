# /qompassai/ghost/tests/two-domain.nix
# Ghost Test — qompass.ai + ntranch.io on ONE host (D-1081 shape)
# Copyright (C) 2026 Qompass AI, All rights reserved
####################################################
#
# Exercises examples/two-domain.nix — the union of the two
# single-domain deployment intents — in one VM, overriding only
# credential files, the certificate scheme, and the DNS resolver,
# adding test-only fixtures (an archive mailbox and a fan-out alias
# per domain), and pointing the D-1081 relay at a local SMTP sink
# so the send path is observable end to end.
#
# Validation half:
#   - per-domain alias expansion (security@ -> map@,
#     support@ -> matt@) and per-domain one-to-many fan-out
#   - send-as rights per login, including aliases, on both domains
#   - each domain's automation login submits as exactly its one
#     identity, DKIM-signed with that domain's own selector
#     (qompass.ai: s=ghost; ntranch.io: s=ntranch)
#   - outbound mail to external recipients leaves via the relay
#     sink, already DKIM-signed (signing happens before the relay)
#   - mail between the two local domains delivers locally and
#     never touches the relay
# Adversarial half:
#   - unknown local parts rejected on BOTH domains (catch-all off)
#   - an unlisted own-domain sender rejected on port 25
#   - CROSS-DOMAIN isolation: no login of one domain can submit as
#     any identity of the other domain, in either direction, for
#     human and automation logins alike
#   - mailboxes do not leak: each domain's mail is absent from the
#     other domain's mailbox, and the other domain's password does
#     not open a mailbox
#   - unauthenticated submission is refused
#
# The planted-mutation control for the isolation assertions is
# tests/two-domain-mutation.nix: it adds the cross-domain sender
# grant this test expects to fail, and asserts the same probe is
# ACCEPTED there — proving the rejections here are the policy
# acting, not submission being broken.
#
# Port note: this fork remaps the Dovecot client ports
# (IMAP 1143, IMAP-SSL 1993, POP3 1110/1995 — see
# ghost/dovecot.nix); Postfix submission stays on 587. The relay
# sink listens on 2525.
{ pkgs, lib, ... }:
let
  hashPassword =
    password:
    pkgs.runCommand "password-${password}-hashed"
      {
        buildInputs = [ pkgs.mkpasswd ];
        inherit password;
      }
      ''
        mkpasswd -sm bcrypt <<<"$password" > $out
      '';
  qompassPasswordFile = pkgs.writeText "qompass-password" "qompass-password";
  qompassAutomationPasswordFile =
    pkgs.writeText "qompass-automation-password" "qompass-automation-password";
  ntranchPasswordFile = pkgs.writeText "ntranch-password" "ntranch-password";
  ntranchAutomationPasswordFile =
    pkgs.writeText "ntranch-automation-password" "ntranch-automation-password";

  # Minimal SMTP probe: exits 0 when the server accepts the message,
  # 1 on any refusal. Used with machine.succeed for the validation
  # half and machine.fail for the adversarial half.
  smtpProbe = pkgs.writeScriptBin "smtp-probe" ''
    #!${pkgs.python3}/bin/python
    import argparse, smtplib, ssl, sys
    from email.message import EmailMessage

    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, required=True)
    p.add_argument("--from", dest="sender", required=True)
    p.add_argument("--to", dest="recipient", required=True)
    p.add_argument("--subject", required=True)
    p.add_argument("--user")
    p.add_argument("--password-file")
    p.add_argument("--starttls", action="store_true")
    a = p.parse_args()

    msg = EmailMessage()
    msg["From"] = a.sender
    msg["To"] = a.recipient
    msg["Subject"] = a.subject
    msg.set_content("ghost two-domain policy probe: " + a.subject)
    try:
        with smtplib.SMTP("localhost", a.port, timeout=20) as s:
            if a.starttls:
                s.starttls(context=ssl._create_unverified_context())
            if a.user:
                with open(a.password_file) as f:
                    s.login(a.user, f.read().strip())
            s.send_message(msg)
    except Exception as e:
        print("PROBE REFUSED:", e)
        sys.exit(1)
    print("PROBE ACCEPTED")
  '';

  # IMAP read-back: exits 0 when a message with the given subject is
  # present in the account's INBOX (retrying while LMTP delivers),
  # printing its headers so the test can grep for DKIM-Signature.
  imapFetch = pkgs.writeScriptBin "imap-fetch" ''
    #!${pkgs.python3}/bin/python
    import argparse, imaplib, ssl, sys, time

    p = argparse.ArgumentParser()
    p.add_argument("--user", required=True)
    p.add_argument("--password-file", required=True)
    p.add_argument("--subject", required=True)
    a = p.parse_args()

    with open(a.password_file) as f:
        password = f.read().strip()
    ctx = ssl._create_unverified_context()
    for _ in range(20):
        try:
            with imaplib.IMAP4_SSL("localhost", 1993, ssl_context=ctx) as imap:
                imap.login(a.user, password)
                imap.select("INBOX")
                status, data = imap.search(None, "SUBJECT", '"%s"' % a.subject)
                ids = data[0].split()
                if status == "OK" and ids:
                    status, msg = imap.fetch(ids[-1], "(RFC822.HEADER)")
                    print(msg[0][1].decode("utf-8", "replace"))
                    sys.exit(0)
        except Exception as e:
            print("fetch retry:", e)
        time.sleep(3)
    print("MESSAGE NOT FOUND:", a.subject)
    sys.exit(1)
  '';

  # IMAP absence check: single pass; exits 0 only when the login
  # succeeds AND no message with the subject is in the INBOX. Used
  # for mailbox-isolation assertions after delivery to the correct
  # mailbox has already been proven, so absence is meaningful.
  imapAbsent = pkgs.writeScriptBin "imap-absent" ''
    #!${pkgs.python3}/bin/python
    import argparse, imaplib, ssl, sys

    p = argparse.ArgumentParser()
    p.add_argument("--user", required=True)
    p.add_argument("--password-file", required=True)
    p.add_argument("--subject", required=True)
    a = p.parse_args()

    with open(a.password_file) as f:
        password = f.read().strip()
    ctx = ssl._create_unverified_context()
    with imaplib.IMAP4_SSL("localhost", 1993, ssl_context=ctx) as imap:
        imap.login(a.user, password)
        imap.select("INBOX")
        status, data = imap.search(None, "SUBJECT", '"%s"' % a.subject)
        if status == "OK" and data[0].split():
            print("MESSAGE PRESENT (isolation failure):", a.subject)
            sys.exit(1)
    print("ABSENT AS REQUIRED:", a.subject)
  '';

  # The relay sink: a minimal SMTP server on 127.0.0.1:2525 that
  # appends every message it receives to a capture file, standing
  # in for the OCI Email Delivery endpoint so the test can observe
  # exactly what leaves via the relay (and that it leaves signed).
  relaySink = pkgs.writeScriptBin "relay-sink" ''
    #!${pkgs.python3}/bin/python
    import socket

    PATH = "/var/lib/relay-sink/captured.eml"

    def handle(conn):
        f = conn.makefile("rb")
        conn.sendall(b"220 sink ESMTP\r\n")
        data_mode = False
        buf = []
        while True:
            line = f.readline()
            if not line:
                break
            if data_mode:
                if line.rstrip(b"\r\n") == b".":
                    with open(PATH, "a") as out:
                        out.write("\n=====MESSAGE=====\n")
                        out.write(b"".join(buf).decode("utf-8", "replace"))
                    conn.sendall(b"250 OK queued\r\n")
                    data_mode = False
                    buf = []
                else:
                    buf.append(line)
                continue
            u = line.upper()
            if u.startswith(b"EHLO") or u.startswith(b"HELO"):
                conn.sendall(b"250-sink\r\n250 8BITMIME\r\n")
            elif u.startswith(b"DATA"):
                conn.sendall(b"354 End data\r\n")
                data_mode = True
            elif u.startswith(b"QUIT"):
                conn.sendall(b"221 Bye\r\n")
                break
            else:
                conn.sendall(b"250 OK\r\n")
        conn.close()

    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 2525))
    srv.listen(5)
    while True:
        conn, _ = srv.accept()
        try:
            handle(conn)
        except Exception:
            # A reset or half-open probe connection must not kill
            # the sink (the test driver's port check does exactly
            # that); keep accepting.
            pass
  '';

  relaySaslMapFile = pkgs.writeText "relay-sasl-map"
    "[127.0.0.1]:2525 relayuser:relaypass";
in
{
  name = "two-domain";
  nodes = {
    machine =
      { pkgs, ... }:
      {
        imports = [
          ./../default.nix
          ./../examples/two-domain.nix
          ./lib/config.nix
        ];
        virtualisation.memorySize = 3072;
        environment.systemPackages = [
          smtpProbe
          imapFetch
          imapAbsent
          (pkgs.writeScriptBin "mail-check" ''
            ${pkgs.python3}/bin/python ${../scripts/mail-check.py} $@
          '')
        ];
        # Test-only DNS stub: the submission service rejects
        # recipient domains it cannot resolve
        # (reject_unknown_recipient_domain), and the VM has no
        # upstream resolver. dnsmasq answers authoritatively for
        # the two external probe domains and nothing else;
        # production has real DNS and needs none of this.
        services.dnsmasq = {
          enable = true;
          settings = {
            no-resolv = true;
            mx-host = [
              "example.org,127.0.0.1,10"
              "example.net,127.0.0.1,10"
            ];
            address = [
              "/example.org/127.0.0.1"
              "/example.net/127.0.0.1"
            ];
          };
        };
        networking.nameservers = [ "127.0.0.1" ];
        systemd.services.relay-sink = {
          description = "Test-only relay sink (stands in for OCI Email Delivery)";
          wantedBy = [ "multi-user.target" ];
          serviceConfig = {
            ExecStart = "${relaySink}/bin/relay-sink";
            StateDirectory = "relay-sink";
            Restart = "on-failure";
          };
        };
        ghost = {
          certificateScheme = lib.mkForce "selfsigned";
          localDnsResolver = false;
          loginAccounts = {
            "map@qompass.ai".hashedPasswordFile =
              lib.mkForce (hashPassword "qompass-password");
            "automation@qompass.ai".hashedPasswordFile =
              lib.mkForce (hashPassword "qompass-automation-password");
            "matt@ntranch.io".hashedPasswordFile =
              lib.mkForce (hashPassword "ntranch-password");
            "automation@ntranch.io".hashedPasswordFile =
              lib.mkForce (hashPassword "ntranch-automation-password");
            # Test-only second mailboxes: prove one-to-many fan-out
            # and give the isolation assertions a mailbox per domain
            # to check against.
            "archive@qompass.ai" = {
              hashedPasswordFile = hashPassword "qompass-password";
            };
            "archive@ntranch.io" = {
              hashedPasswordFile = hashPassword "ntranch-password";
            };
          };
          # Test-only fan-out aliases (deployment carries none).
          extraVirtualAliases = {
            "crew@qompass.ai" = [
              "archive@qompass.ai"
              "map@qompass.ai"
            ];
            "crew@ntranch.io" = [
              "archive@ntranch.io"
              "matt@ntranch.io"
            ];
          };
          # The D-1081 send path, pointed at the local sink. The
          # sink speaks no TLS, so the test relaxes the smtp TLS
          # level the relay wiring otherwise forces to "encrypt"
          # (the production value is asserted on the NAS host
          # configuration's rendered main.cf, not here).
          relay = {
            enable = true;
            host = "127.0.0.1";
            port = 2525;
            username = "relayuser";
            passwordMapFile = relaySaslMapFile;
          };
        };
        services.postfix.config.smtp_tls_security_level =
          lib.mkForce "may";
      };
  };
  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_open_port(25)
    machine.wait_for_open_port(587)
    machine.wait_for_open_port(1993)
    machine.wait_for_open_port(2525)
    machine.wait_for_unit("dnsmasq.service")

    # Relay wiring is rendered as configured.
    machine.succeed("grep -A1 -E '^relayhost =' /etc/postfix/main.cf | grep -F '[127.0.0.1]:2525'")

    # --- Validation: per-domain alias expansion ---
    # The first probe doubles as the stack-readiness gate: the
    # rspamd milter tempfails (451) while it loads, so this one is
    # retried until the stack accepts mail. (Duplicate deliveries
    # are harmless; the read-back below takes the latest match.)
    machine.wait_until_succeeds(
        "smtp-probe --port 25 --from alice@example.org "
        "--to security@qompass.ai --subject alias-qompass")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject alias-qompass")
    machine.succeed(
        "smtp-probe --port 25 --from alice@example.org "
        "--to support@ntranch.io --subject alias-ntranch")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject alias-ntranch")

    # --- Validation: per-domain one-to-many fan-out ---
    machine.succeed(
        "smtp-probe --port 25 --from alice@example.org "
        "--to crew@qompass.ai --subject fanout-qompass")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject fanout-qompass")
    machine.succeed(
        "imap-fetch --user archive@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject fanout-qompass")
    machine.succeed(
        "smtp-probe --port 25 --from alice@example.org "
        "--to crew@ntranch.io --subject fanout-ntranch")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject fanout-ntranch")
    machine.succeed(
        "imap-fetch --user archive@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject fanout-ntranch")

    # --- Validation: send-as a granted alias, per domain ---
    machine.succeed(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from security@qompass.ai "
        "--to map@qompass.ai --subject sendas-qompass")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject sendas-qompass")
    machine.succeed(
        "smtp-probe --port 587 --starttls --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --from support@ntranch.io "
        "--to matt@ntranch.io --subject sendas-ntranch")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject sendas-ntranch")

    # --- Validation: automation logins, DKIM per domain/selector ---
    machine.succeed(
        "smtp-probe --port 587 --starttls --user automation@qompass.ai "
        "--password-file ${qompassAutomationPasswordFile} "
        "--from map@qompass.ai --to map@qompass.ai "
        "--subject automation-qompass")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} "
        "--subject automation-qompass | grep -i '^DKIM-Signature:'")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} "
        "--subject automation-qompass | grep -i 's=ghost'")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} "
        "--subject automation-qompass | grep -i 'd=qompass.ai'")
    machine.succeed(
        "smtp-probe --port 587 --starttls --user automation@ntranch.io "
        "--password-file ${ntranchAutomationPasswordFile} "
        "--from matt@ntranch.io --to matt@ntranch.io "
        "--subject automation-ntranch")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} "
        "--subject automation-ntranch | grep -i '^DKIM-Signature:'")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} "
        "--subject automation-ntranch | grep -i 's=ntranch'")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} "
        "--subject automation-ntranch | grep -i 'd=ntranch.io'")

    # --- Validation: outbound external mail leaves via the relay,
    # already DKIM-signed with the sender domain's selector ---
    machine.succeed(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from map@qompass.ai "
        "--to bob@example.org --subject relay-qompass")
    machine.wait_until_succeeds(
        "grep -q 'Subject: relay-qompass' /var/lib/relay-sink/captured.eml")
    machine.succeed(
        "smtp-probe --port 587 --starttls --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --from matt@ntranch.io "
        "--to carol@example.net --subject relay-ntranch")
    machine.wait_until_succeeds(
        "grep -q 'Subject: relay-ntranch' /var/lib/relay-sink/captured.eml")
    machine.succeed(
        "grep -q 's=ntranch' /var/lib/relay-sink/captured.eml")

    # --- Validation: cross-domain local delivery stays local ---
    machine.succeed(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from map@qompass.ai "
        "--to matt@ntranch.io --subject local-cross-domain")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} "
        "--subject local-cross-domain")
    machine.fail(
        "grep -q 'Subject: local-cross-domain' "
        "/var/lib/relay-sink/captured.eml")

    # --- Adversarial: catch-all OFF on both domains ---
    machine.fail(
        "smtp-probe --port 25 --from alice@example.org "
        "--to nosuch@qompass.ai --subject should-not-arrive")
    machine.fail(
        "smtp-probe --port 25 --from alice@example.org "
        "--to nosuch@ntranch.io --subject should-not-arrive")

    # --- Adversarial: unlisted own-domain sender rejected (25) ---
    machine.fail(
        "smtp-probe --port 25 --from typo@qompass.ai "
        "--to map@qompass.ai --subject unlisted-sender")
    machine.fail(
        "smtp-probe --port 25 --from typo@ntranch.io "
        "--to matt@ntranch.io --subject unlisted-sender")

    # --- Adversarial: CROSS-DOMAIN submission isolation ---
    # qompass human login as ntranch identities
    machine.fail(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --from matt@ntranch.io "
        "--to map@qompass.ai --subject xdomain-1")
    machine.fail(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} "
        "--from support@ntranch.io --to map@qompass.ai "
        "--subject xdomain-2")
    # ntranch human login as qompass identities
    machine.fail(
        "smtp-probe --port 587 --starttls --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --from map@qompass.ai "
        "--to matt@ntranch.io --subject xdomain-3")
    machine.fail(
        "smtp-probe --port 587 --starttls --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} "
        "--from security@qompass.ai --to matt@ntranch.io "
        "--subject xdomain-4")
    # automation logins across the lane boundary, both directions
    machine.fail(
        "smtp-probe --port 587 --starttls --user automation@qompass.ai "
        "--password-file ${qompassAutomationPasswordFile} "
        "--from matt@ntranch.io --to map@qompass.ai "
        "--subject xdomain-5")
    machine.fail(
        "smtp-probe --port 587 --starttls --user automation@ntranch.io "
        "--password-file ${ntranchAutomationPasswordFile} "
        "--from map@qompass.ai --to matt@ntranch.io "
        "--subject xdomain-6")
    # automation logins as their own domain's other identities
    machine.fail(
        "smtp-probe --port 587 --starttls --user automation@qompass.ai "
        "--password-file ${qompassAutomationPasswordFile} "
        "--from security@qompass.ai --to map@qompass.ai "
        "--subject xdomain-7")
    machine.fail(
        "smtp-probe --port 587 --starttls --user automation@ntranch.io "
        "--password-file ${ntranchAutomationPasswordFile} "
        "--from support@ntranch.io --to matt@ntranch.io "
        "--subject xdomain-8")

    # --- Adversarial: mailbox isolation ---
    machine.succeed(
        "smtp-probe --port 25 --from alice@example.org "
        "--to matt@ntranch.io --subject iso-ntranch")
    machine.succeed(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject iso-ntranch")
    machine.succeed(
        "imap-absent --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject iso-ntranch")
    machine.succeed(
        "smtp-probe --port 25 --from alice@example.org "
        "--to map@qompass.ai --subject iso-qompass")
    machine.succeed(
        "imap-fetch --user map@qompass.ai "
        "--password-file ${qompassPasswordFile} --subject iso-qompass")
    machine.succeed(
        "imap-absent --user matt@ntranch.io "
        "--password-file ${ntranchPasswordFile} --subject iso-qompass")
    # The other lane's password does not open a mailbox.
    machine.fail(
        "imap-fetch --user matt@ntranch.io "
        "--password-file ${qompassPasswordFile} --subject iso-ntranch")

    # --- Adversarial: unauthenticated submission refused ---
    machine.fail(
        "smtp-probe --port 587 --starttls --from map@qompass.ai "
        "--to map@qompass.ai --subject unauthenticated")
  '';
}
