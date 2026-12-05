// What readings and the disk's ratings of its attributes are: two different numbers.

import { Info } from '../components/Info'

export function RatingInfo() {
  return (
    <Info label="About readings and ratings" width={380}>
      <p>Each attribute has two different numbers.</p>
      <p>
        <b>The reading</b> is what the disk counts or measures: hours, °C, errors, timed-out
        commands. Spindle compares it with the baseline and charts it. For an error counter, 0 is
        best and a rise is what matters.
      </p>
      <p>
        <b>The rating</b> (SMART’s “normalized value”) is the disk’s own score of the attribute,
        with no unit. It usually starts at 100 (on some attributes at 200 or 253) and falls as the
        attribute gets worse. <b>Worst</b> is the lowest it has ever been. When the rating falls to
        its <b>threshold</b>, the disk counts the attribute as failed; a threshold of 0 never fails.
      </p>
      <p>
        So a disk with 99 timed-out commands can still rate them 100: the 99 is a count, the 100 a
        score. Some disks use the rating for something else: the temperature in °C, or 100 minus it.
      </p>
    </Info>
  )
}
