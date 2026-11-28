#!/usr/bin/env python3
"""Generate the golden corpus for the ghost-mcp Rust port.

Drives the pinned upstream reference (fuck_data_brokers.py, b2d8a66)
through a fixed scenario with a fixed clock and a counter-based
reference generator, and writes every output the Rust side must
reproduce byte-for-byte into tests/golden.json.

Run from anywhere:  python3 tests/gen_golden.py /path/to/upstream/repo
The upstream repo defaults to the estate's review copy.
"""
import itertools
import json
import sys
import tempfile
from pathlib import Path

UPSTREAM = Path(sys.argv[1]) if len(sys.argv) > 1 else Path.home() / "workspace/fck-data-brokers-review-20261127/repo"
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(UPSTREAM))

import fuck_data_brokers as fdb  # noqa: E402

FIXTURES = HERE / "fixtures"
REGISTRY = (FIXTURES / "registry.csv").read_text(encoding="utf-8")
OREGON = (FIXTURES / "oregon.csv").read_text(encoding="utf-8")
TEXAS = (FIXTURES / "texas.csv").read_text(encoding="utf-8")

NOW = [1735689600]  # 2025-01-01T00:00:00Z; the scenario advances it explicitly.
REF_COUNTER = itertools.count(1)


def reset_refs():
    global REF_COUNTER
    REF_COUNTER = itertools.count(1)


fdb.now = lambda: NOW[0]  # noqa: E731
fdb.new_ref = lambda: "req-%08x" % next(REF_COUNTER)  # noqa: E731
fdb.SOURCES = [dict(source, least=1) for source in fdb.SOURCES]

TMP = Path(tempfile.mkdtemp(prefix="ghost-mcp-golden-"))
fdb.APPS_LIST = TMP / "no-platforms.json"
fdb.MORE_LIST = TMP / "no-more.json"
import os

os.environ["FDB_HOME"] = str(TMP / "home")


def normalize(value):
    """Replace the temp home path so outputs are machine-independent."""
    if isinstance(value, str):
        return value.replace(str(TMP / "home"), "<HOME>")
    if isinstance(value, list):
        return [normalize(item) for item in value]
    if isinstance(value, dict):
        return {key: normalize(item) for key, item in value.items()}
    return value


def fetcher(url, known=None):
    assert url == fdb.REGISTRY_URL, url
    return REGISTRY, {"etag": '"v-ca"', "last_modified": ""}


# write_list and load_brokers call the module-level fetch: patch it too, so
# the whole run is offline and deterministic.
fdb.fetch = fetcher


golden = {"now_start": NOW[0]}

# ---------------------------------------------------------------- S1: gather
or_file = TMP / "oregon.csv"
or_file.write_text(OREGON, encoding="utf-8")
tx_file = TMP / "texas.csv"
tx_file.write_text(TEXAS, encoding="utf-8")
gathered, problems = fdb.gather(None, fetcher, files={"or": str(or_file), "tx": str(tx_file)})
golden["gather"] = {"brokers": gathered["brokers"], "sources": gathered["sources"], "problems": problems}

# ---------------------------------------------------------------- S2: write_list x3
target = TMP / "list.json"
report1 = fdb.write_list(target, {"or": str(or_file)})
golden["list_report_1"] = report1
golden["list_file_1"] = target.read_text(encoding="utf-8")
report2 = fdb.write_list(target)
golden["list_report_2"] = report2
golden["list_file_2"] = target.read_text(encoding="utf-8")
or_file.write_text(OREGON.replace('"DATA-00010","Brand New Broker LLC"', '"DATA-00012","Newest Broker Inc"'), encoding="utf-8")
report3 = fdb.write_list(target, {"or": str(or_file)})
golden["list_report_3"] = report3
golden["list_file_3"] = target.read_text(encoding="utf-8")

# ---------------------------------------------------------------- S3: classifier corpus
CASES = {
    "Your information has been deleted from our systems.": "done",
    "We have removed your records and opted you out of future sales.": "done",
    "We were unable to locate any records matching the information provided.": "no_record",
    "To proceed, please send a copy of your government-issued photo ID.": "wants_id",
    "Please submit your request through our privacy portal.": "use_form",
    "This mailbox does not accept privacy requests by email.": "use_form",
    "We need additional information to locate your record.": "wants_details",
    "We are unable to process your request.": "refused",
    "Your request has been denied.": "refused",
    "Thank you for contacting us. We have received your request. Ticket 48213.": "received",
    "Greetings from the support team.": "unclear",
    "We do not have sufficient information to verify your identity. Please provide additional information.": "wants_details",
    "Your data will be deleted within 45 days.": "received",
    "Your request cannot be completed at this time.": "refused",
    "We have not deleted your data because we could not verify you.": "refused",
    "Unfortunately your information cannot be removed.": "refused",
    "We have no record of you in our systems.": "no_record",
    "We do not hold any personal information about you.": "no_record",
    "To opt out, please visit https://example.com/optout": "use_form",
    "Please click the link below to verify your email address and confirm your request.": "click_link",
    "Your information has been deleted. If you need additional information, contact us.": "done",
    "We will be in touch once all necessary actions have been completed.": "received",
    "We will contact you if we need any additional information.": "received",
    "You do not need to fill in the opt-out form.": "unclear",
    "It has not been completed yet. Our team will email you when it is done.": "received",
    "After review, your information has been deleted.": "done",
    "If you want us to proceed, please send a copy of your passport.": "wants_id",
    "Once you provide additional information, we will continue.": "wants_details",
    "You do not need to call us. Please submit your request through our privacy portal.": "use_form",
    "Your information has been deleted. Questions? Write to privacy@example.com instead of replying.": "done",
    "This mailbox is not monitored. Please use our web form.": "use_form",
    "We have received your request and will respond within 45 days.": "received",
}
REAL_ACK = (
    "Hi, Thank you for contacting us. We're writing to confirm that we have received your privacy request and have "
    "begun processing it in accordance with applicable privacy regulations. Our team is now working on your request, "
    "and we will be in touch if we need any additional information from you or once all necessary actions have been "
    "completed. If you have any questions or need additional assistance, please feel free to contact us. "
    "Reference Code: 0000. Regards, Privacy Officer"
)
REAL_STATUS = (
    "Thank you for following up, and we apologize for the delay in getting back to you. Here is where your request "
    "stands. The deletion request we submitted for you on November 26 is on file with our Data Privacy team under "
    "reference #0000. It has not been completed yet, so your information can still appear on our site until it is. "
    "You do not need to submit another request or fill in the opt-out form. The request on file covers it. Our Data "
    "Privacy team will email you directly once it is completed, or if they need anything more from you to verify the "
    "request. We are closing this ticket only because your question has been answered. Your removal request itself "
    "stays open with the Data Privacy team under reference #0000."
)
corpus = [[text, kind] for text, kind in CASES.items()]
corpus.append([REAL_ACK, "received"])
corpus.append([REAL_STATUS, "received"])
for text, kind in corpus:
    actual = fdb.classify(text)
    assert actual == kind, f"generator corpus drift: {text!r} -> {actual}, expected {kind}"
golden["classify"] = corpus

# ---------------------------------------------------------------- S4: one letter per place
letters_by_place = {}
for place in fdb.PLACES:
    reset_refs()
    state = {"profile": None, "brokers": {}, "requests": {}}
    fdb.set_profile(state, "Avery Exampleton", "avery@example.com", "Sampleville", "CA", "USA", place)
    fdb.add_broker(state, "Example Broker", "privacy@broker.example.com")
    request = fdb.prepare(state)[0]
    letters_by_place[place] = {
        "ref": request["ref"],
        "subject": request["subject"],
        "body": request["body"],
    }
golden["letters_by_place"] = letters_by_place

# ---------------------------------------------------------------- S5: the campaign flow
reset_refs()
NOW[0] = 1735689600
state = fdb.load()
fdb.set_profile(state, "Avery Exampleton", "avery@example.com", "Sampleville", "CA", "USA", "california")
campaign = {}
campaign["import_counts"] = fdb.import_registry(state, REGISTRY)
made = fdb.prepare(state, 3)
campaign["letters"] = [
    {"ref": r["ref"], "to": state["brokers"][r["broker"]]["email"], "subject": r["subject"], "body": r["body"]}
    for r in made
]
fdb.mark_sent(state, [r["ref"] for r in made])
ref1, ref2, ref3 = (r["ref"] for r in made)
campaign["reply_id_1"] = normalize(fdb.read_reply(state, ref1, "Please send a copy of your driver's license."))
campaign["reply_id_2"] = normalize(fdb.read_reply(state, ref1, "We still require your photo ID."))
campaign["chase_early"] = normalize(fdb.chase(state))
NOW[0] += 8 * fdb.DAY
campaign["chase_late"] = normalize(fdb.chase(state))
campaign["reply_done"] = normalize(fdb.read_reply(state, ref2, "Your information has been deleted."))
campaign["reply_form"] = normalize(fdb.read_reply(state, ref3, "Please submit your request through our privacy portal."))
campaign["status"] = fdb.status(state)
campaign["find"] = fdb.find_brokers(state, "broker 1")
campaign["skip"] = fdb.skip_brokers(state, "broker 2")
campaign["more"] = fdb.more(state)
extra = fdb.prepare(state, 1)[0]
fdb.mark_sent(state, [extra["ref"]])
state["requests"][extra["ref"]]["sent_at"] = NOW[0] - 50 * fdb.DAY
state["requests"][extra["ref"]]["due_at"] = NOW[0] - 1
chased = fdb.chase(state)
campaign["reminder"] = normalize(chased["reminders"][0])
golden["campaign"] = campaign

# ---------------------------------------------------------------- S6: platform letters
reset_refs()
state = {"profile": None, "brokers": {}, "requests": {}}
fdb.set_profile(state, "Avery Exampleton", "avery@example.com", "Sampleville", "CA", "USA", "eu")
state["brokers"]["app-test"] = {
    "name": "Test Platform",
    "email": "privacy@testplatform.example.com",
    "website": "testplatform.example.com",
    "rights_url": "https://testplatform.example.com/privacy",
    "source": "platform, read on its own pages",
}
keep = fdb.prepare(state, 5, "Test Platform")[0]
del state["requests"][keep["ref"]]
reset_refs()
all_request = fdb.prepare(state, 5, "Test Platform", everything=True)[0]
golden["app_letters"] = {
    "keep": {"subject": keep["subject"], "body": keep["body"]},
    "all": {"subject": all_request["subject"], "body": all_request["body"]},
}

# ---------------------------------------------------------------- S7: teach flow
reset_refs()
NOW[0] = 1735689600
state = {"profile": None, "brokers": {}, "requests": {}}
fdb.set_profile(state, "Avery Exampleton", "avery@example.com", "Sampleville", "CA", "USA", "california")
fdb.import_registry(state, REGISTRY)
request = fdb.prepare(state, 1)[0]
fdb.mark_sent(state, [request["ref"]])
odd = "Your file is now in the purge queue with our vendor."
golden["teach_flow"] = {
    "first": normalize(fdb.read_reply(state, request["ref"], odd)),
    "taught": fdb.teach(state, "received", "  In the PURGE queue "),
    "second": normalize(fdb.read_reply(state, request["ref"], odd)),
}

# ---------------------------------------------------------------- S8: pages
reset_refs()
NOW[0] = 1735689600
state = {"profile": None, "brokers": {}, "requests": {}}
fdb.set_profile(state, "Avery Exampleton", "avery@example.com", "Sampleville", "CA", "USA", "california")
fdb.import_registry(state, REGISTRY)
fdb.prepare(state, 2)
form_request = fdb.prepare_forms(state, 1)
# prepare_forms needs a broker with no email; the registry has none, so add one by hand.
if not form_request:
    state["brokers"]["me-form"] = {
        "name": "Form Only Broker",
        "email": "",
        "website": "formonly.example.com",
        "rights_url": "",
        "source": "added by you",
    }
    form_request = fdb.prepare_forms(state, 1)
sent = fdb.prepare(state, 1)[0]
fdb.mark_sent(state, [sent["ref"]])
fdb.read_reply(state, sent["ref"], "Please send a copy of your passport.")
golden["pages"] = {
    "send": Path(fdb.write_send_page(state)).read_text(encoding="utf-8"),
    "forms": Path(fdb.write_forms_page(state)).read_text(encoding="utf-8"),
}

out = HERE / "golden.json"
out.write_text(json.dumps(golden, indent=1, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
print(f"golden corpus written to {out}")
