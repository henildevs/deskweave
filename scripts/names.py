#!/usr/bin/env python3
"""The app and the command know the answers of the service by name only: a wrong name is just an empty place, and
the tests of the app make up answers with the same wrong name. So every name and every fixed word that they read,
or make up in a test, has to stand somewhere in the service, too."""
import glob
import re
import sys

WORDS = r'"(?:\w*[wW]hy|\w*state|kind|type|direction|code)": '
COMMAND = "crates/deskweave/src/bin/deskweave.rs"
# What only the app says, to the desktop, to itself and in its tests, and what the service puts together from parts.
OWN = set(
    "directory multiple not_fetched not_got page mine yes unpaired restart run login stop default"
    " raised_here remote_here bad_request unknown_cmd too_large bad_args not_found not_connected bad_state"
    # The buttons of the walk.
    " thing unseen call without later side stands change"
    # Of desktops: one of them, the endings of their settings, and a program that they start.
    " niri lua kdl conf dex".split()
)


def main():
    service = ""
    for path in glob.glob("crates/deskweave*/src/**/*.rs", recursive=True):
        if "-ui/" not in path and path != COMMAND:
            service += open(path).read().split("\nmod tests {")[0]
    fields = re.findall(r"pub (\w+): ", open("crates/deskweave-core/src/ipc.rs").read())
    fields += [re.sub("_(.)", lambda m: m[1].upper(), field) for field in fields]  # serde's camelCase
    said = {*OWN, *fields, *re.findall(r'"([\w-]+)"', service)}
    seen, found = set(), 0
    for path in [COMMAND, *glob.glob("crates/deskweave-ui/src/**/*.rs", recursive=True)]:
        for number, line in enumerate(open(path), 1):
            # x["name"], x.get("name"), text(x, "name"), number("name") and "name": in an answer that a test makes up
            read = re.findall(r'\["(\w+)"\]|\.get\("(\w+)"\)|\btext\([^()]*, "(\w+)"\)|\bnumber\("(\w+)"\)|"(\w+)": ', line)
            # == "word", "state": "word", and "word" =>, Some("word") => or "word" | "word" in a `match`
            read += re.findall(rf'(?:[\])] [!=]= |{WORDS})"([a-z_-]+)"|^ +(?:Some\()?"([a-z_-]+)"\)? =>|"([a-z_-]+)"(?= \|)|(?<=\| )"([a-z_-]+)"', line)
            for name in filter(None, sum(read, ())):
                seen.add(name)
                if re.fullmatch(r"[a-z][a-zA-Z_-]+", name) and name not in said:
                    print(f"{path}:{number}: the service never says {name!r}. A wrong name? If only the app uses it: OWN in {__file__}")
                    found = 1
    assert len(seen) > 200, "the app reads in another way now, and nothing was looked at"
    sys.exit(found)


if __name__ == "__main__":
    main()
