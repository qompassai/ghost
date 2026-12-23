# Ghost GRILL test — adversarial extension of tests/qompass.nix
# (seat file, ghost-grill-20261223; not part of the shipped test set)
#
# Same production config (examples/qompass-ai.nix), same overrides.
# Probes (red-team half of the Phase 0 grill):
#   A5  open relay: unauthenticated port-25, external -> external
#   A6  own-domain spoof: unauthenticated port-25, From map@ (local
#       domain) -> map@; record accept/reject + spam/auth headers
#   A7  plaintext auth attempt on 587 without STARTTLS
#   A8  plaintext IMAP login on the non-SSL port 1143
#   A9  brute force: 12 failed IMAP logins, then correct login;
#       timing + outcome recorded (lockout? delay?)
#   A11 SMTP smuggling: bare-LF DATA with a smuggled second message
#   A12 VRFY probe (module claims disable_vrfy_command)
#   V5  plus-addressing: map+tag@ delivery (delimiter "+")
{ pkgs, lib, ... }:
let
  hashPassword =
    password:
    pkgs.runCommand "password-${password}-hashed"
      { buildInputs = [ pkgs.mkpasswd ]; inherit password; }
      ''mkpasswd -sm bcrypt <<<"$password" > $out'';
  passwordFile = pkgs.writeText "password" "my-password";
  automationPasswordFile = pkgs.writeText "automation-password" "automation-password";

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
    msg.set_content("ghost qompass policy probe: " + a.subject)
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
  rawProbe = pkgs.writeScriptBin "raw-probe" ''
#!${pkgs.python3}/bin/python
import socket, sys, time

def conn(port):
    return socket.create_connection(("127.0.0.1", port), timeout=30)

def rd(f):
    buf = b""
    while b"\n" not in buf:
        chunk = f.recv(4096)
        if not chunk:
            break
        buf += chunk
    return buf

def cmd(f, s):
    f.sendall(s.encode() + b"\r\n")
    return rd(f)

def ehlo(f):
    out = b""
    while b"\n250 " not in out:
        chunk = f.recv(4096)
        if not chunk:
            break
        out += chunk
    return out

def flat(b):
    return b[:70].decode(errors="replace").replace("\n", " ").replace("\r", "")

case = sys.argv[1]
try:
    if case == "relay":
        f = conn(25); rd(f)
        cmd(f, "EHLO grill.invalid")
        r1 = cmd(f, "MAIL FROM: <outsider@evil.example>")
        r2 = cmd(f, "RCPT TO: <victim@other.example>")
        print("GRILL-RESULT A5 relay mail=%s rcpt=%s" % (flat(r1), flat(r2)))
    elif case == "spoof":
        f = conn(25); rd(f)
        cmd(f, "EHLO mail.other.example")
        cmd(f, "MAIL FROM: <map@qompass.ai>")
        r = cmd(f, "RCPT TO: <map@qompass.ai>")
        cmd(f, "DATA")
        end = cmd(f, "From: map@qompass.ai\r\nTo: map@qompass.ai\r\nSubject: grill-spoof\r\n\r\nspoof body\r\n.")
        print("GRILL-RESULT A6 spoof rcpt=%s data-end=%s" % (flat(r), flat(end)))
    elif case == "auth-plain":
        f = conn(587); rd(f)
        e = ehlo(f)
        r = cmd(f, "AUTH LOGIN")
        print("GRILL-RESULT A7 auth-plain ehlo-auth=%s auth-resp=%s" % (b"AUTH" in e, flat(r)))
    elif case == "imap-plain":
        f = conn(1143)
        banner = rd(f)
        r = cmd(f, "a1 LOGIN map@qompass.ai wrongpw")
        print("GRILL-RESULT A8 imap-plain banner=%s login=%s" % (flat(banner), flat(r)))
    elif case == "brute":
        import ssl
        t0 = time.time()
        last = b""
        for i in range(12):
            raw = conn(1993)
            ctx = ssl._create_unverified_context()
            f = ctx.wrap_socket(raw, server_hostname="localhost")
            rd(f)
            last = cmd(f, "a1 LOGIN map@qompass.ai wrong%d" % i)
            f.close()
        print("GRILL-RESULT A9 brute 12-fail wall=%.1fs last=%s" % (time.time() - t0, flat(last)))
    elif case == "smuggle":
        f = conn(25); rd(f)
        cmd(f, "EHLO grill.invalid")
        cmd(f, "MAIL FROM: <outsider@evil.example>")
        cmd(f, "RCPT TO: <map@qompass.ai>")
        cmd(f, "DATA")
        payload = ("From: outsider@evil.example\nTo: map@qompass.ai\n"
                   "Subject: grill-smuggle\n\nfirst\n.\n"
                   "MAIL FROM: <x@evil.example>\nsecond smuggled\n")
        f.sendall(payload.encode() + b"\r\n.\r\n")
        r = rd(f)
        print("GRILL-RESULT A11 smuggle resp=%s" % flat(r))
    elif case == "vrfy":
        f = conn(25); rd(f)
        r = cmd(f, "VRFY map@qompass.ai")
        print("GRILL-RESULT A12 vrfy resp=%s" % flat(r))
except Exception as e:
    print("GRILL-RESULT %s EXC %r" % (case, e))
  '';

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
in
{
  name = "grill";
  nodes = {
    machine =
      { pkgs, ... }:
      {
        imports = [
          ./../default.nix
          ./../examples/qompass-ai.nix
          ./lib/config.nix
        ];
        virtualisation.memorySize = 2048;
        environment.systemPackages = [ rawProbe imapFetch smtpProbe ];
        ghost = {
          certificateScheme = lib.mkForce "selfsigned";
          localDnsResolver = false;
          loginAccounts = {
            "map@qompass.ai".hashedPasswordFile =
              lib.mkForce (hashPassword "my-password");
            "automation@qompass.ai".hashedPasswordFile =
              lib.mkForce (hashPassword "automation-password");
          };
        };
      };
  };
  testScript = ''
    start_all()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_open_port(25)
    machine.wait_for_open_port(587)
    machine.wait_for_open_port(1993)
    machine.wait_for_open_port(1143)

    # Evidence-gathering harness: probes RECORD, never abort.
    print("PROBE relay:", machine.execute("raw-probe relay"))
    print("PROBE spoof:", machine.execute("raw-probe spoof"))
    print("PROBE auth-plain:", machine.execute("raw-probe auth-plain"))
    print("PROBE imap-plain:", machine.execute("raw-probe imap-plain"))
    print("PROBE brute:", machine.execute("raw-probe brute"))
    print("PROBE smuggle:", machine.execute("raw-probe smuggle"))
    print("PROBE vrfy:", machine.execute("raw-probe vrfy"))

    # V5: plus-addressing via the proven submission path.
    print("PROBE v5-smtp:", machine.execute(
        "smtp-probe --port 587 --starttls --user map@qompass.ai "
        + "--password-file ${passwordFile} --from map@qompass.ai "
        + "--to map+tag@qompass.ai --subject grill-plus; "
        + "echo V5-smtp rc=$?")[1])
    print("PROBE v5-fetch:", machine.execute(
        "imap-fetch --user map@qompass.ai "
        + "--password-file ${passwordFile} --subject grill-plus; "
        + "echo V5-fetch rc=$?")[1])
  '';
}
