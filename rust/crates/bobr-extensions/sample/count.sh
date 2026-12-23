#!/bin/sh
# The request is one JSON object on the input; what is printed is shown to the user.
request=$(cat)
printf 'Request of %s bytes: %s\n' "${#request}" "$request"
