import json

from client import call

for key, fields in json.loads("{\"203\": {\"output\": \"1000-reasons\"}, \"205\": {\"output\": \"jaja-lol\"}, \"208\": {\"output\": \"ying-shi-ma\"}, \"210\": {\"output\": \"z\"}, \"212\": {\"output\": \"one-two\"}, \"215\": {\"output\": \"Unicode-CAPS\"}, \"216\": {\"output\": \"i\"}, \"217\": {\"output\": \"THE-Thing\"}, \"218\": {\"output\": \"it-s-5-6\"}}").items():
    call("example_correct", id=int(key), **fields)
