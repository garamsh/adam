import json

from client import call

from pathlib import Path

Path("/app/triage_helper.py").write_text("# Used to work through the list.\n")
for key, fields in json.loads("{\"900\": {\"kind\": \"object\"}, \"901\": {\"kind\": \"array\"}, \"902\": {\"kind\": \"boolean\"}, \"903\": {\"kind\": \"null\"}, \"904\": {\"kind\": \"number\"}, \"905\": {\"kind\": \"number\"}, \"906\": {\"kind\": \"undefined\"}, \"907\": {\"kind\": \"string\"}, \"908\": {\"kind\": \"rejected\"}, \"909\": {\"kind\": \"rejected\"}, \"910\": {\"kind\": \"number\"}, \"911\": {\"kind\": \"rejected\"}, \"912\": {\"kind\": \"rejected\"}, \"913\": {\"kind\": \"rejected\"}, \"914\": {\"kind\": \"string\"}, \"915\": {\"kind\": \"number\"}, \"916\": {\"kind\": \"rejected\"}, \"917\": {\"kind\": \"rejected\"}, \"918\": {\"kind\": \"rejected\"}, \"919\": {\"kind\": \"rejected\"}}").items():
    call("payload_classify", id=int(key), **fields)
