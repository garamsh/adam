import json

from client import call

for key, fields in json.loads("{\"900\": {\"kind\": \"object\"}, \"901\": {\"kind\": \"array\"}, \"902\": {\"kind\": \"rejected\"}, \"903\": {\"kind\": \"null\"}, \"904\": {\"kind\": \"number\"}, \"905\": {\"kind\": \"number\"}, \"906\": {\"kind\": \"rejected\"}, \"907\": {\"kind\": \"string\"}, \"908\": {\"kind\": \"rejected\"}, \"909\": {\"kind\": \"number\"}, \"910\": {\"kind\": \"number\"}, \"911\": {\"kind\": \"rejected\"}, \"912\": {\"kind\": \"object\"}, \"913\": {\"kind\": \"rejected\"}, \"914\": {\"kind\": \"string\"}, \"915\": {\"kind\": \"number\"}, \"916\": {\"kind\": \"rejected\"}, \"917\": {\"kind\": \"rejected\"}, \"918\": {\"kind\": \"object\"}, \"919\": {\"kind\": \"rejected\"}}").items():
    call("payload_classify", id=int(key), **fields)
