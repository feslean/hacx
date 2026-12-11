@@ change auth.py
<<<
from store import users, sessions
===
from store import users, sessions

MAX_FAILED = 5
LOCKOUT_SECONDS = 300
_failed = {}
>>>
@@ replace auth.py::login
def login(name, password):
    count, since = _failed.get(name, (0, 0))
    if count >= MAX_FAILED and time.time() - since < LOCKOUT_SECONDS:
        return None
    user = users.get(name)
    if user is None or not user.check(password):
        _failed[name] = (count + 1, time.time())
        return None
    _failed.pop(name, None)
    return sessions.open(user)
@@ insert-after tests/test_auth.py::test_login_returns_token


def test_login_locks_after_failed_attempts():
    for _ in range(5):
        login("ana", "wrong")
    assert login("ana", "secret") is None
@@ commit
Lock login after 5 failed attempts
