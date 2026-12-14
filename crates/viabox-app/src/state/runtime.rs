use super::*;

impl RuntimeState {
    pub(crate) fn receive_status(&mut self, status: Status) {
        self.tick = Local::now().timestamp().max(0) as u64;
        self.core_usage = status.memory;
        self.totals = Totals {
            upload: status.uplink_total.max(0) as u64,
            download: status.downlink_total.max(0) as u64,
        };

        if !status.traffic_available {
            return;
        }

        if let Some(previous) = self.samples.back().map(|sample| sample.second) {
            for second in (previous + 1).max(self.tick.saturating_sub(59))..self.tick {
                self.samples.push_back(Sample {
                    second,
                    upload: 0,
                    download: 0,
                });
            }
        }

        self.samples.push_back(Sample {
            second: self.tick,
            upload: status.uplink.max(0) as u64,
            download: status.downlink.max(0) as u64,
        });

        while self.samples.len() > 60 {
            self.samples.pop_front();
        }
    }
}
