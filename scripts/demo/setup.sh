#!/bin/bash
# Rebuild the demo project and capture real hx output for the GIF.
set -e
D="$(cd "$(dirname "$0")" && pwd)"
rm -rf "$D/shop"
mkdir -p "$D/shop/tests"
cd "$D/shop"
git init -q
git config user.name dev
git config user.email dev@example.com
git config core.autocrlf false
cat > auth.py <<'EOF'
import time

from store import users, sessions


def login(name, password):
    user = users.get(name)
    if user is None or not user.check(password):
        return None
    return sessions.open(user)


def logout(token):
    sessions.close(token)
EOF
cat > store.py <<'EOF'
class Users:
    def __init__(self):
        self._by_name = {}

    def get(self, name):
        return self._by_name.get(name)


class Sessions:
    def open(self, user):
        return f"tok-{user.name}"

    def close(self, token):
        pass


users = Users()
sessions = Sessions()
EOF
cat > api.py <<'EOF'
from auth import login, logout


def post_login(request):
    token = login(request["name"], request["password"])
    if token is None:
        return 401, {"error": "bad credentials"}
    return 200, {"token": token}


def post_logout(request):
    logout(request["token"])
    return 204, {}
EOF
cat > tests/test_auth.py <<'EOF'
from auth import login


def test_login_rejects_bad_password():
    assert login("ana", "wrong") is None


def test_login_returns_token():
    assert login("ana", "secret").startswith("tok-")
EOF
cat > AGENTS.md <<'EOF'
# Rules for agents
- Every public function in auth.py has a test in tests/test_auth.py.
- Limits and timeouts live as constants at the top of the module.
EOF
git add -A
git commit -qm "Login and logout"
hx status > /dev/null 2>&1
hx explore login rate limit failed attempts > "$D/explore.txt" 2>&1
hx edit -f "$D/lockout.hx" > "$D/edit.txt" 2>&1
echo done
