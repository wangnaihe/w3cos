"""Dependency-free regression for the browser RSS sampler's lifetime."""

import runpy
import sys
import threading
from contextlib import contextmanager
from pathlib import Path
from types import SimpleNamespace


def exercise(path):
    runner = runpy.run_path(str(path))
    run_browser = runner["run_browser"]
    sampled = threading.Event()
    observations = []
    closed = []

    class Page:
        @contextmanager
        def expect_console_message(self, _predicate, timeout):
            assert timeout == 10
            yield SimpleNamespace(
                value=SimpleNamespace(text='W3COS_PERF_RESULT {"status":"ok","checksum":37}')
            )
            if self.fail:
                raise TimeoutError("missing console receipt")

        def goto(self, url, wait_until):
            assert url.endswith("?workload=compute") and wait_until == "commit"
            assert sampled.wait(1), "RSS sampler did not observe the active browser"

    class Browser:
        def new_context(self, **kwargs):
            return SimpleNamespace(new_page=lambda: page)

        def close(self):
            closed.append(True)

    def rss(_roots):
        if threading.current_thread() is threading.main_thread():
            return (11, 0, set())
        observations.append(23)
        sampled.set()
        return (23, 0, set())

    run_browser.__globals__["chrome_roots"] = lambda: [1234]
    run_browser.__globals__["tree_rss_cpu"] = rss
    page = Page()
    pw = SimpleNamespace(chromium=SimpleNamespace(launch=lambda **kwargs: Browser()))
    server = SimpleNamespace(port=12345)
    threads_before = set(threading.enumerate())

    for page.fail in (False, True, False):
        sampled.clear()
        try:
            result = run_browser(pw, server, "compute", 10)
        except TimeoutError as exc:
            assert page.fail and str(exc) == "missing console receipt"
        else:
            assert not page.fail, "missing receipt should not return success"
            assert result["peak_rss_kb"] == 23 and result["steady_rss_kb"] == 11
            assert result["result"]["checksum"] == 37
        assert set(threading.enumerate()) == threads_before, "browser RSS sampler leaked"
    assert len(closed) == 3
    print("RSS sampler exits after success and missing receipt; subsequent run unaffected")


if __name__ == "__main__":
    exercise(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).with_name("run.py"))
