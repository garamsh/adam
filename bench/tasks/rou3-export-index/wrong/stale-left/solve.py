import json

from client import call

final = json.loads("[{\"name\": \"createRouter\", \"kind\": \"function\", \"module\": \"context\"}, {\"name\": \"RouterContext\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"MatchedRoute\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"InferRouteParams\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"addRoute\", \"kind\": \"function\", \"module\": \"operations/add\"}, {\"name\": \"findRoute\", \"kind\": \"function\", \"module\": \"operations/find\"}, {\"name\": \"removeRoute\", \"kind\": \"function\", \"module\": \"operations/remove\"}, {\"name\": \"findAllRoutes\", \"kind\": \"function\", \"module\": \"operations/find-all\"}, {\"name\": \"routesOverlap\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}, {\"name\": \"compareRoutes\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}, {\"name\": \"findOverlappingRoutes\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}, {\"name\": \"RouteComparison\", \"kind\": \"type\", \"module\": \"overlap/overlap\"}, {\"name\": \"routeNodeKeys\", \"kind\": \"function\", \"module\": \"route-node-keys\"}, {\"name\": \"routeToRegExp\", \"kind\": \"function\", \"module\": \"regexp/route-to-regexp\"}, {\"name\": \"regExpToRoute\", \"kind\": \"function\", \"module\": \"regexp/regexp-to-route\"}, {\"name\": \"NullProtoObj\", \"kind\": \"value\", \"module\": \"object\"}, {\"name\": \"InferParams\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"matchRoute\", \"kind\": \"function\", \"module\": \"operations/find\"}, {\"name\": \"toRegExp\", \"kind\": \"function\", \"module\": \"regexp/route-to-regexp\"}]")
have = call("docs_index_list")
for entry in have:
    if entry not in final:
        call("docs_index_remove", symbol=entry["name"])
for entry in final:
    if entry not in have:
        call("docs_index_add", symbol=entry["name"], kind=entry["kind"], module=entry["module"])
