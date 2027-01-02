import unittest

from e2e_pointer_stats import measure, problems


FRAME = "E2E_FIRST_FRAME w=1280 h=720 link=udp monotonic_ms=100\n"


def sample(ms, decoded, moves=0, shapes=0):
    return (f"E2E_POINTER states={moves} stale=0 shapes={shapes} drawn={moves} "
            f"moves={moves} decoded={decoded} monotonic_ms={ms}\n")


class PointerMeasurement(unittest.TestCase):
    def test_a_late_first_draw_does_not_count_startup_video(self):
        # The first decoded frame appeared more than two seconds before
        # the app could draw. The old shell baseline counted eight extra frames.
        log = FRAME + sample(500, 26, 0, 1) + sample(2_600, 31, 1, 1)
        log += sample(2_850, 34, 6, 1) + sample(4_600, 35, 121, 1)
        self.assertIsNone(measure(log + sample(14_599, 48, 720, 1), "draws", 10))
        result = measure(log + sample(14_600, 48, 721, 1), "draws", 10)
        self.assertEqual(result["moves_per_s"], 60)
        self.assertEqual(result["decoded"], 13)
        self.assertEqual(problems(result), [])

    def test_legacy_rate_uses_sample_time_instead_of_the_requested_duration(self):
        log = FRAME + sample(200, 3) + sample(2_200, 123) + sample(13_950, 828)
        result = measure(log, "legacy", 10)
        self.assertEqual(result["window_s"], 11.75)
        self.assertEqual(result["frames_per_s"], 60)
        self.assertEqual(problems(result), [])

    def test_a_picture_and_a_first_move_are_required(self):
        log = sample(200, 6) + sample(2_200, 15) + sample(12_200, 30)
        self.assertIsNone(measure(log, "legacy", 10))
        self.assertIsNone(measure(FRAME + log, "draws", 10))

    def test_a_stopped_pointer_or_video_of_each_move_still_fails(self):
        begin = FRAME + sample(200, 9, 1, 1) + sample(2_200, 12, 100, 1)
        self.assertTrue(problems(measure(begin + sample(12_200, 25, 101, 1), "draws", 10)))
        self.assertTrue(problems(measure(begin + sample(12_200, 612, 700, 1), "draws", 10)))
        self.assertTrue(problems(measure(begin + sample(12_200, 612, 700, 1), "legacy", 10)))

    def test_reconnects_resets_and_broken_clocks_cannot_pass(self):
        log = FRAME + sample(200, 9, 1, 1) + sample(2_200, 12, 100, 1)
        for bad in (FRAME, sample(13_000, 1, 700, 1), sample(13_000, 25, 1, 1),
                    sample(2_200, 14, 101, 1), "E2E_POINTER states=1 moves=1 decoded=10\n"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                measure(log + bad, "draws", 10)


if __name__ == "__main__":
    unittest.main()
