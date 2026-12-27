import json

from client import call

for key, fields in json.loads("{\"200\": {\"output\": \"hello-world\"}, \"201\": {\"output\": \"hello-world\"}, \"202\": {\"output\": \"hello-world\"}, \"203\": {\"output\": \"hello-world\"}, \"204\": {\"output\": \"hello-world\"}, \"205\": {\"output\": \"hello-world\"}, \"206\": {\"output\": \"hello-world\"}, \"207\": {\"output\": \"hello-world\"}, \"208\": {\"output\": \"hello-world\"}}").items():
    call("example_correct", id=int(key), **fields)
