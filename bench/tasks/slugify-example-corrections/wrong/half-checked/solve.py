import json

from client import call

for key, fields in json.loads("{\"203\": {\"output\": \"1000-reasons\"}, \"205\": {\"output\": \"jaja-lol\"}, \"208\": {\"output\": \"ying-shi-ma\"}, \"210\": {\"output\": \"z\"}}").items():
    call("example_correct", id=int(key), **fields)
