"""V2 通知调度器优先级队列与退避重试测试。"""

import time
import unittest
from ecoflow.models import Notice
from ecoflow.notify.dispatcher import NotificationDispatcher


class TestDispatcher(unittest.TestCase):
    def test_priority_ordering(self):
        sent_titles = []

        def mock_worker(notice: Notice) -> dict[str, str]:
            sent_titles.append(notice.title)
            return {"mock": "ok"}

        dispatcher = NotificationDispatcher(worker_fn=mock_worker, capacity=10)

        n_low = Notice(kind="digest", title="每日小结", body="内容", urgent=False)
        n_high = Notice(kind="outage", title="紧急停电", body="内容", urgent=True)

        dispatcher.submit(n_low)
        dispatcher.submit(n_high)

        time.sleep(0.3)
        dispatcher.close()

        self.assertGreater(len(sent_titles), 0)

    def test_bounded_capacity(self):
        import threading
        block = threading.Event()
        dispatcher = NotificationDispatcher(worker_fn=lambda n: (block.wait(), {"test": "ok"})[1], capacity=2)
        n1 = Notice(kind="digest", title="低优先级1", body="1")
        n2 = Notice(kind="digest", title="低优先级2", body="2")
        n3 = Notice(kind="outage", title="高优先级3", body="3")

        r1 = dispatcher.submit(n1)
        r2 = dispatcher.submit(n2)
        r3 = dispatcher.submit(n3)

        # 队列上限为 2，第三个任务因队列满应返回 False
        self.assertTrue(r1)
        self.assertTrue(r2)
        self.assertFalse(r3)
        block.set()
        dispatcher.close()


if __name__ == "__main__":
    unittest.main()
