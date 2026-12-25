import unittest
from agent import pressure, Responder


class TestQuality(unittest.TestCase):
    def test_pressure(self):
        old = (0, 100, 20, 10, 50)
        self.assertEqual(pressure(old, (1, 200, 40, 10, 50), 100), 80)
        self.assertEqual(pressure(old, (1, 200, 110, 10, 11250050), 100), 90)
        self.assertEqual(pressure(old, (1, 200, 110, 15000010, 50), 100), 100)
        self.assertIsNone(pressure(old, (1, 200, 110, 0, 50), 100))

    def test_reply(self):
        service = Responder()
        packet = b'PQ01' + bytes(18)
        for bad in [packet[:-1], packet+b'x', bytes(22), packet[:-2]+bytes([8,0])]:
            self.assertIsNone(service.reply(bad, 'local', 1, 20))
        self.assertIsNone(service.reply(packet, 'local', 1, None))
        for _ in range(64):
            self.assertEqual(service.reply(packet, 'local', 1, 85), packet[:-1]+bytes([85]))
        self.assertIsNone(service.reply(packet, 'local', 1, 85))
        self.assertIsNotNone(service.reply(packet, 'local', 2, 85))


if __name__ == '__main__':
    unittest.main()
