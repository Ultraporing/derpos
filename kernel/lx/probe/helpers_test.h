// Self-test of the helpers of the emulation layer that compute something, against known answers.
#include <linux/bitmap.h>
#include <linux/cpumask.h>
#include <linux/time.h>
#include <crypto/sha2.h>

static void test_helpers(void)
{
	// FIPS 180-4 examples: one block, and two blocks
	static const u8 one[] = { 0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea };
	static const u8 two[] = { 0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8 };
	DECLARE_BITMAP(map, 128) = { 0 };
	u8 digest[32];
	struct tm tm;
	bool ok;

	sha256("abc", 3, digest);
	ok = !memcmp(digest, one, sizeof(one));
	sha256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", 56, digest);
	ok = ok && !memcmp(digest, two, sizeof(two));
	time64_to_tm(951782400, 0, &tm); // 2000-02-29, a Tuesday
	ok = ok && tm.tm_year == 100 && tm.tm_mon == 1 && tm.tm_mday == 29 && tm.tm_wday == 2 && tm.tm_yday == 59;
	time64_to_tm(-1, 0, &tm); // 1969-12-31 23:59:59
	ok = ok && tm.tm_year == 69 && tm.tm_mon == 11 && tm.tm_mday == 31 && tm.tm_hour == 23 && tm.tm_sec == 59;
	__set_bit(2, map);
	ok = ok && bitmap_find_next_zero_area(map, 128, 0, 4, 0) == 3 && find_last_bit(map, 128) == 2;
	ok = ok && cpumask_first(cpumask_of(1)) == 1;
	pr_info("probe: helpers %s\n", ok ? "ok" : "WRONG");
}
