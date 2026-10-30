import contextlib
import copy
import io
import json
import sys
import threading
import time
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor
import ecoflow_history as history
import test_fresh_confirmation as confirmation


class NotificationDispatcherTests(unittest.TestCase):
    def pusher(self, channels=None):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["monitor"].update(log_file="", state_file="", digest_hour=-1)
        data["push"]["channels"] = channels or ["console"]
        return monitor.Pusher(monitor.Config(data, Path(__file__).resolve().parents[1]), Mock())

    def notice(self, kind="startup", title="test", body="dummy"):
        return monitor.Notice(kind, title, body)

    def wait_idle(self, dispatcher):
        with dispatcher._condition:
            self.assertTrue(dispatcher._condition.wait_for(lambda: not dispatcher._active, timeout=3))

    def retry_event(self, pusher):
        scheduled = threading.Event()
        pusher.log.side_effect = lambda text, *args: scheduled.set() if "通知将重试" in text else None
        return scheduled

    def test_slow_channel_does_not_block_submission(self):
        pusher = self.pusher()
        started, release = threading.Event(), threading.Event()
        def slow(channel, notice):
            started.set()
            if not release.wait(3):
                raise RuntimeError("test did not release slow sender")
            return True, "ok"
        pusher._send_one = Mock(side_effect=slow)
        dispatcher = monitor.NotificationDispatcher(pusher)
        try:
            self.assertTrue(dispatcher.submit(self.notice()))
            self.assertTrue(started.wait(2))
            self.assertTrue(dispatcher.submit(self.notice(title="next")))
            self.assertFalse(release.is_set())
            self.assertEqual(pusher._send_one.call_count, 1)
        finally:
            release.set()
            dispatcher.close()
        self.assertFalse(dispatcher._thread.is_alive())

    def test_queue_capacity_is_bounded_and_full_is_visible(self):
        pusher = self.pusher()
        started, release = threading.Event(), threading.Event()
        def slow(channel, notice):
            started.set()
            release.wait(3)
            return True, "ok"
        pusher._send_one = Mock(side_effect=slow)
        dispatcher = monitor.NotificationDispatcher(pusher, capacity=1)
        try:
            self.assertTrue(dispatcher.submit(self.notice(title="first")))
            self.assertTrue(started.wait(2))
            self.assertTrue(dispatcher.submit(self.notice(title="second")))
            self.assertFalse(dispatcher.submit(self.notice(title="third")))
            self.assertEqual(len(dispatcher._queue), 1)
            self.assertEqual(len(dispatcher._active), 2)
            self.assertTrue(any("队列已满" in call.args[0] for call in pusher.log.call_args_list))
        finally:
            release.set()
            dispatcher.close()
        self.assertEqual(pusher._send_one.call_count, 2)

    def test_duplicate_pending_notification_is_delivered_once(self):
        pusher = self.pusher()
        started, release = threading.Event(), threading.Event()
        def slow(channel, notice):
            started.set()
            release.wait(3)
            return True, "ok"
        pusher._send_one = Mock(side_effect=slow)
        dispatcher = monitor.NotificationDispatcher(pusher)
        try:
            notice = self.notice()
            self.assertTrue(dispatcher.submit(notice, scope="device-a"))
            self.assertTrue(started.wait(2))
            for _ in range(10):
                self.assertTrue(dispatcher.submit(self.notice(), scope="device-a"))
            self.assertEqual(len(dispatcher._active), 1)
        finally:
            release.set()
            dispatcher.close()
        self.assertEqual(pusher._send_one.call_count, 1)

    def test_new_event_after_completion_is_not_suppressed(self):
        pusher = self.pusher()
        pusher._send_one = Mock(return_value=(True, "ok"))
        with monitor.NotificationDispatcher(pusher) as dispatcher:
            dispatcher.submit(self.notice())
            self.wait_idle(dispatcher)
            dispatcher.submit(self.notice())
            self.wait_idle(dispatcher)
        self.assertEqual(pusher._send_one.call_count, 2)

    def test_same_notification_for_two_devices_is_not_merged(self):
        pusher = self.pusher()
        pusher._send_one = Mock(return_value=(True, "ok"))
        with monitor.NotificationDispatcher(pusher) as dispatcher:
            dispatcher.submit(self.notice(), scope="device-a")
            dispatcher.submit(self.notice(), scope="device-b")
            self.wait_idle(dispatcher)
        self.assertEqual(pusher._send_one.call_count, 2)

    def test_enqueue_copies_notice_before_caller_can_change_it(self):
        pusher = self.pusher()
        release = threading.Event()
        seen = []
        def slow(channel, notice):
            release.wait(3)
            seen.append(notice.title)
            return True, "ok"
        pusher._send_one = Mock(side_effect=slow)
        dispatcher = monitor.NotificationDispatcher(pusher)
        try:
            notice = self.notice(title="original")
            dispatcher.submit(notice)
            notice.title = "changed"
        finally:
            release.set()
            dispatcher.close()
        self.assertEqual(seen, ["original"])

    def test_only_failed_channels_retry_and_success_is_not_resent(self):
        pusher = self.pusher(["first", "second"])
        count = {"first": 0, "second": 0}
        def send(channel, notice):
            count[channel] += 1
            if channel == "second" and count[channel] < 3:
                return False, "REJECTED: HTTP 500"
            return True, "ok"
        pusher._send_one = Mock(side_effect=send)
        with monitor.NotificationDispatcher(pusher, retry_delay=0) as dispatcher:
            dispatcher.submit(self.notice())
            self.wait_idle(dispatcher)
        self.assertEqual(count, {"first": 1, "second": 3})
        self.assertEqual(dispatcher._active, {})

    def test_all_transport_failures_have_three_attempt_limit(self):
        pusher = self.pusher(["first", "second"])
        pusher._send_one = Mock(return_value=(False, "UNKNOWN: 网络请求结果未确认（TimeoutError）"))
        with monitor.NotificationDispatcher(pusher, retry_delay=0) as dispatcher:
            dispatcher.submit(self.notice())
            self.wait_idle(dispatcher)
        self.assertEqual(pusher._send_one.call_count, 6)
        self.assertTrue(any("重试次数已用尽" in call.args[0] for call in pusher.log.call_args_list))

    def test_business_rejection_and_malformed_response_do_not_blindly_retry(self):
        for info in ("REJECTED: errcode=40001", "UNKNOWN: 响应不是合法 JSON", "未配置 push.webhook.url"):
            with self.subTest(info=info):
                pusher = self.pusher()
                pusher._send_one = Mock(return_value=(False, info))
                with monitor.NotificationDispatcher(pusher, retry_delay=0) as dispatcher:
                    dispatcher.submit(self.notice())
                    self.wait_idle(dispatcher)
                self.assertEqual(pusher._send_one.call_count, 1)

    def test_new_notification_precedes_delayed_retry(self):
        pusher = self.pusher()
        scheduled = self.retry_event(pusher)
        seen = []
        def send(channel, notice):
            seen.append(notice.title)
            return (False, "REJECTED: HTTP 500") if len(seen) == 1 else (True, "ok")
        pusher._send_one = Mock(side_effect=send)
        with monitor.NotificationDispatcher(pusher, retry_delay=0.1) as dispatcher:
            dispatcher.submit(self.notice(title="old"))
            self.assertTrue(scheduled.wait(2))
            dispatcher.submit(self.notice(title="new"))
            self.wait_idle(dispatcher)
        self.assertEqual(seen, ["old", "new", "old"])

    def test_recovery_cancels_old_outage_retry_for_same_device(self):
        pusher = self.pusher()
        scheduled = self.retry_event(pusher)
        seen = []
        def send(channel, notice):
            seen.append(notice.kind)
            return (False, "REJECTED: HTTP 500") if notice.kind == "outage" else (True, "ok")
        pusher._send_one = Mock(side_effect=send)
        with monitor.NotificationDispatcher(pusher, retry_delay=3600) as dispatcher:
            dispatcher.submit(self.notice("outage"), scope="device-a")
            self.assertTrue(scheduled.wait(2))
            dispatcher.submit(self.notice("recovery"), scope="device-a")
            self.wait_idle(dispatcher)
        self.assertEqual(seen, ["outage", "recovery"])
        self.assertTrue(any("取消已过时" in call.args[0] for call in pusher.log.call_args_list))

    def test_another_device_recovery_does_not_cancel_outage_retry(self):
        pusher = self.pusher()
        scheduled = self.retry_event(pusher)
        seen = []
        def send(channel, notice):
            seen.append(notice.kind)
            return (False, "REJECTED: HTTP 500") if len(seen) == 1 else (True, "ok")
        pusher._send_one = Mock(side_effect=send)
        with monitor.NotificationDispatcher(pusher, retry_delay=0.1) as dispatcher:
            dispatcher.submit(self.notice("outage"), scope="device-a")
            self.assertTrue(scheduled.wait(2))
            dispatcher.submit(self.notice("recovery"), scope="device-b")
            self.wait_idle(dispatcher)
        self.assertEqual(seen, ["outage", "recovery", "outage"])

    def test_close_cancels_retries_and_worker_exits(self):
        pusher = self.pusher()
        scheduled = self.retry_event(pusher)
        pusher._send_one = Mock(return_value=(False, "REJECTED: HTTP 500"))
        dispatcher = monitor.NotificationDispatcher(pusher, retry_delay=3600)
        dispatcher.submit(self.notice())
        self.assertTrue(scheduled.wait(2))
        dispatcher.close()
        self.assertFalse(dispatcher._thread.is_alive())
        self.assertEqual(dispatcher._active, {})
        self.assertEqual(dispatcher._queue, [])
        self.assertEqual(pusher._send_one.call_count, 1)
        self.assertFalse(dispatcher.submit(self.notice(title="after close")))

    def test_close_timeout_reports_pending_and_stops_after_inflight_request(self):
        pusher = self.pusher(["first", "second"])
        started, release = threading.Event(), threading.Event()
        def slow(channel, notice):
            started.set()
            release.wait(3)
            return True, "ok"
        pusher._send_one = Mock(side_effect=slow)
        dispatcher = monitor.NotificationDispatcher(pusher)
        try:
            dispatcher.submit(self.notice(title="first"))
            self.assertTrue(started.wait(2))
            dispatcher.submit(self.notice(title="pending"))
            dispatcher.close(timeout=0)
            self.assertTrue(dispatcher._abort.is_set())
            self.assertEqual(dispatcher._queue, [])
            self.assertTrue(any("丢弃 1 条" in call.args[0] for call in pusher.log.call_args_list))
        finally:
            release.set()
            dispatcher.close()
        self.assertFalse(dispatcher._thread.is_alive())
        self.assertEqual(pusher._send_one.call_count, 1)
        self.assertEqual(dispatcher._active, {})

    def test_worker_exception_is_logged_and_has_bounded_retry(self):
        pusher = self.pusher()
        pusher.send = Mock(side_effect=RuntimeError("dummy failure"))
        pusher._send_one = Mock(return_value=(True, "ok"))
        with monitor.NotificationDispatcher(pusher, retry_delay=0) as dispatcher:
            dispatcher.submit(self.notice())
            self.wait_idle(dispatcher)
        pusher.send.assert_called_once()
        pusher._send_one.assert_called_once()
        self.assertTrue(any("工作线程发送异常" in call.args[0] for call in pusher.log.call_args_list))

    def test_full_queue_stops_retry_with_visible_failure(self):
        pusher = self.pusher()
        started, release = threading.Event(), threading.Event()
        def send(channel, notice):
            if notice.title == "failed":
                started.set()
                release.wait(3)
                return False, "REJECTED: HTTP 500"
            return True, "ok"
        pusher._send_one = Mock(side_effect=send)
        dispatcher = monitor.NotificationDispatcher(pusher, capacity=1, retry_delay=0)
        try:
            dispatcher.submit(self.notice(title="failed"))
            self.assertTrue(started.wait(2))
            self.assertTrue(dispatcher.submit(self.notice(title="queued")))
            release.set()
            self.wait_idle(dispatcher)
        finally:
            release.set()
            dispatcher.close()
        self.assertEqual(pusher._send_one.call_count, 2)
        self.assertTrue(any("重试队列已满" in call.args[0] for call in pusher.log.call_args_list))

    def test_new_outage_cancels_obsolete_recovery_retry(self):
        pusher = self.pusher()
        scheduled = self.retry_event(pusher)
        seen = []
        def send(channel, notice):
            seen.append(notice.kind)
            return (False, "REJECTED: HTTP 500") if notice.kind == "recovery" else (True, "ok")
        pusher._send_one = Mock(side_effect=send)
        with monitor.NotificationDispatcher(pusher, retry_delay=3600) as dispatcher:
            dispatcher.submit(self.notice("recovery"), scope="device-a")
            self.assertTrue(scheduled.wait(2))
            dispatcher.submit(self.notice("outage"), scope="device-a")
            self.wait_idle(dispatcher)
        self.assertEqual(seen, ["recovery", "outage"])

    def test_exception_leaving_context_still_finishes_first_send_and_closes_thread(self):
        pusher = self.pusher()
        pusher._send_one = Mock(return_value=(True, "ok"))
        dispatcher = monitor.NotificationDispatcher(pusher)
        with self.assertRaisesRegex(RuntimeError, "test exit"):
            with dispatcher:
                dispatcher.submit(self.notice())
                raise RuntimeError("test exit")
        self.assertFalse(dispatcher._thread.is_alive())
        self.assertEqual(dispatcher._active, {})
        pusher._send_one.assert_called_once()

    def test_thread_start_failure_does_not_leave_job_or_thread(self):
        pusher = self.pusher()
        dispatcher = monitor.NotificationDispatcher(pusher)
        with patch.object(threading.Thread, "start", side_effect=RuntimeError("mock failure")):
            self.assertFalse(dispatcher.submit(self.notice()))
        dispatcher.close()
        self.assertEqual(dispatcher._active, {})
        self.assertEqual(dispatcher._queue, [])
        self.assertIsNone(dispatcher._thread)

    def test_synchronous_cli_pusher_does_not_create_delivery_thread(self):
        pusher = self.pusher()
        pusher._send_one = Mock(return_value=(True, "ok"))
        with patch.object(threading.Thread, "start") as start:
            self.assertEqual(pusher.send(self.notice()), {"console": "ok"})
        start.assert_not_called()

    def test_protocol_lines_do_not_interleave_with_worker_logs(self):
        class SlowStream:
            encoding = "utf-8"
            def __init__(self):
                self.parts = []
            def write(self, text):
                self.parts.append(text)
                time.sleep(0.0005)
                return len(text)
            def flush(self):
                pass
        stream = SlowStream()
        logger = monitor.Logger(self.pusher().cfg)
        def log_many():
            for n in range(20):
                logger(f"worker log {n}")
        with contextlib.redirect_stdout(stream):
            thread = threading.Thread(target=log_many)
            thread.start()
            for n in range(20):
                monitor.emit_status_line(json.dumps({"type": "river3_status", "n": n}))
            thread.join(3)
        self.assertFalse(thread.is_alive())
        lines = "".join(stream.parts).splitlines()
        self.assertEqual(len(lines), 40)
        frames = [json.loads(line) for line in lines if line.startswith("{")]
        self.assertEqual([frame["n"] for frame in frames], list(range(20)))

    def test_main_loop_samples_on_schedule_while_notification_is_blocked(self):
        helper = confirmation.FreshConfirmationTests()
        cfg = helper.config()
        on, off = {"local_ac_line": 1, "soc": 95}, {"local_ac_line": 0, "soc": 95}
        source = helper.fake_source([(on, 1), (off, 2), (off, 3), (on, 4), (on, 5)])
        original_read = source.read
        now, sleeps, results, seen = [1000.0], [], [], []
        sampled, sending, release = threading.Event(), threading.Event(), threading.Event()
        def read(*args, **kwargs):
            value = original_read(*args, **kwargs)
            now[0] += 2  # Each sample takes two seconds; polling should sleep only eight.
            return value
        source.read = Mock(side_effect=read)
        def sleep(seconds):
            sleeps.append(seconds)
            if len(sleeps) >= 5:
                sampled.set()
                raise KeyboardInterrupt
            now[0] += seconds
        def send(channel, notice):
            seen.append(notice.kind)
            sending.set()
            release.wait(3)
            return True, "ok"
        def run():
            try:
                results.append(monitor.cmd_run(cfg, Mock(), types.SimpleNamespace(verbose=False)))
            except BaseException as error:
                results.append(error)
        with contextlib.redirect_stdout(io.StringIO()), \
             patch.object(monitor, "AppSource", return_value=source), \
             patch.object(monitor, "load_state", return_value={}), \
             patch.object(monitor, "save_state"), \
             patch.object(monitor.time, "time", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "sleep", side_effect=sleep), \
             patch.object(history, "append_sample"), \
             patch.object(monitor.Pusher, "_send_one", side_effect=send), \
             patch.object(monitor.SafetyGuard, "_run") as command:
            thread = threading.Thread(target=run)
            thread.start()
            try:
                self.assertTrue(sending.wait(2))
                self.assertTrue(sampled.wait(2))
                self.assertFalse(release.is_set())
                self.assertEqual(source.read.call_count, 5)
                self.assertEqual(sleeps, [8.0] * 5)
            finally:
                release.set()
                thread.join(3)
            self.assertFalse(thread.is_alive())
        self.assertEqual(results, [0])
        self.assertEqual(seen, ["outage", "recovery"])
        source.close.assert_called_once()
        command.assert_not_called()


if __name__ == "__main__":
    unittest.main()
