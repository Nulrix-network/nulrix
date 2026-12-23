#pragma once

// Zero-dependency POSIX TCP Stratum v1 (`tensorhash-stratum/1.0`) client for TensorHash v1.2.
// Features:
//   - Bounded line framing (4 KiB max)
//   - Automatic reconnect on socket drop
//   - Non-blocking submit queue so GPU CUDA Graphs never stall on network I/O
//   - Exact 16-bit `worker_prefix` partitioning (`nonce = (worker_prefix << 48) | local_nonce`)

#include <arpa/inet.h>
#include <errno.h>
#include <netdb.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#include <atomic>
#include <chrono>
#include <mutex>
#include <queue>
#include <string>
#include <thread>
#include <vector>

namespace tensorhash_stratum {

static constexpr size_t kMaxLineBytes = 4096;

struct ActiveJob {
  uint64_t generation = 0;
  std::string job_id;
  uint64_t height = 0;
  uint16_t worker_prefix = 1;
  uint8_t header_hash[32]{};
  uint8_t share_target[32]{};
  uint8_t block_target[32]{};
  bool valid = false;
};

struct SubmitItem {
  std::string job_id;
  uint64_t nonce;
};

class StratumClient {
 public:
  StratumClient(std::string host, int port, std::string worker, std::string pass)
      : host_(std::move(host)),
        port_(port),
        worker_(std::move(worker)),
        pass_(std::move(pass)) {}

  ~StratumClient() { stop(); }

  void start() {
    running_.store(true);
    net_thread_ = std::thread([this]() { io_loop(); });
  }

  void stop() {
    running_.store(false);
    if (net_thread_.joinable()) {
      net_thread_.join();
    }
  }

  uint64_t job_generation() const { return job_gen_.load(std::memory_order_acquire); }

  bool get_active_job(ActiveJob& out) {
    std::lock_guard<std::mutex> lk(job_mu_);
    if (!job_.valid) return false;
    out = job_;
    return true;
  }

  void submit_share(const std::string& job_id, uint64_t nonce) {
    std::lock_guard<std::mutex> lk(submit_mu_);
    if (submit_queue_.size() < 256) {
      submit_queue_.push({job_id, nonce});
    }
  }

  uint64_t accepted_shares() const { return accepted_.load(std::memory_order_relaxed); }
  uint64_t rejected_shares() const { return rejected_.load(std::memory_order_relaxed); }
  uint64_t submitted_shares() const { return submitted_.load(std::memory_order_relaxed); }
  bool is_connected() const { return connected_.load(std::memory_order_relaxed); }

 private:
  static bool hex_to_bytes_32(const std::string& hex, uint8_t out[32]) {
    if (hex.size() != 64) return false;
    auto nib = [](char c) -> int {
      if (c >= '0' && c <= '9') return c - '0';
      if (c >= 'a' && c <= 'f') return c - 'a' + 10;
      if (c >= 'A' && c <= 'F') return c - 'A' + 10;
      return -1;
    };
    for (int i = 0; i < 32; ++i) {
      int hi = nib(hex[2 * i]);
      int lo = nib(hex[2 * i + 1]);
      if (hi < 0 || lo < 0) return false;
      out[i] = static_cast<uint8_t>((hi << 4) | lo);
    }
    return true;
  }

  static bool extract_quoted_params(const std::string& line, std::vector<std::string>& out) {
    out.clear();
    size_t pos = line.find("\"params\"");
    if (pos == std::string::npos) return false;
    size_t lb = line.find('[', pos);
    if (lb == std::string::npos) return false;
    size_t rb = line.find(']', lb + 1);
    if (rb == std::string::npos) return false;
    size_t cur = lb + 1;
    while (cur < rb) {
      size_t q1 = line.find('"', cur);
      if (q1 == std::string::npos || q1 >= rb) break;
      size_t q2 = line.find('"', q1 + 1);
      if (q2 == std::string::npos || q2 > rb) return false;
      out.push_back(line.substr(q1 + 1, q2 - q1 - 1));
      cur = q2 + 1;
    }
    return true;
  }

  static int64_t extract_int_id(const std::string& line) {
    size_t pos = line.find("\"id\":");
    if (pos == std::string::npos) return -1;
    pos += 5;
    while (pos < line.size() && (line[pos] == ' ' || line[pos] == '\t')) ++pos;
    if (pos >= line.size() || (line[pos] != '-' && (line[pos] < '0' || line[pos] > '9'))) {
      return -1;
    }
    return strtoll(line.c_str() + pos, nullptr, 10);
  }

  static bool send_all(int fd, const std::string& data) {
    size_t off = 0;
    while (off < data.size()) {
      ssize_t n = ::send(fd, data.data() + off, data.size() - off, MSG_NOSIGNAL);
      if (n <= 0) {
        if (n < 0 && errno == EINTR) continue;
        return false;
      }
      off += static_cast<size_t>(n);
    }
    return true;
  }

  int connect_socket() {
    struct addrinfo hints {};
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    std::string port_str = std::to_string(port_);
    struct addrinfo* res = nullptr;
    if (::getaddrinfo(host_.c_str(), port_str.c_str(), &hints, &res) != 0 || !res) {
      return -1;
    }

    int fd = -1;
    for (struct addrinfo* ai = res; ai != nullptr; ai = ai->ai_next) {
      fd = ::socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
      if (fd < 0) continue;

      struct timeval tv {};
      tv.tv_sec = 10;
      tv.tv_usec = 0;
      ::setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
      ::setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
      int one = 1;
      ::setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));

      if (::connect(fd, ai->ai_addr, ai->ai_addrlen) == 0) {
        break;
      }
      ::close(fd);
      fd = -1;
    }
    ::freeaddrinfo(res);
    return fd;
  }

  void handle_line(const std::string& line, uint16_t& cur_prefix) {
    // 1) Server job broadcast (`mining.notify`)
    if (line.find("\"mining.notify\"") != std::string::npos &&
        line.find("\"method\"") != std::string::npos) {
      std::vector<std::string> params;
      if (!extract_quoted_params(line, params) || params.size() < 6) return;

      ActiveJob next_job{};
      next_job.job_id = params[0];
      next_job.height = strtoull(params[1].c_str(), nullptr, 10);
      next_job.worker_prefix = cur_prefix;
      if (!hex_to_bytes_32(params[2], next_job.header_hash)) return;
      if (!hex_to_bytes_32(params[3], next_job.share_target)) return;
      if (!hex_to_bytes_32(params[4], next_job.block_target)) return;
      next_job.valid = true;

      uint64_t new_gen = 0;
      {
        std::lock_guard<std::mutex> lk(job_mu_);
        new_gen = job_.generation + 1;
        next_job.generation = new_gen;
        job_ = next_job;
      }
      job_gen_.store(new_gen, std::memory_order_release);
      printf("[stratum] new job=%s height=%llu prefix=%04x hdr=%s..\n",
             next_job.job_id.c_str(),
             static_cast<unsigned long long>(next_job.height),
             unsigned(cur_prefix),
             params[2].substr(0, 12).c_str());
      fflush(stdout);
      return;
    }

    int64_t id = extract_int_id(line);
    // 2) Subscribe response (id == 1): extract 16-bit worker_prefix
    if (id == 1) {
      size_t inner_end = line.find("],");
      if (inner_end != std::string::npos) {
        size_t q1 = line.find('"', inner_end + 2);
        size_t q2 = (q1 != std::string::npos) ? line.find('"', q1 + 1) : std::string::npos;
        if (q1 != std::string::npos && q2 != std::string::npos && q2 > q1 + 1) {
          std::string phex = line.substr(q1 + 1, q2 - q1 - 1);
          cur_prefix = static_cast<uint16_t>(strtoul(phex.c_str(), nullptr, 16) & 0xFFFFu);
          printf("[stratum] subscribed: assigned worker_prefix=0x%04x\n", unsigned(cur_prefix));
          fflush(stdout);
        }
      }
      return;
    }

    // 3) Authorize response (id == 2)
    if (id == 2) {
      bool ok = (line.find("\"result\":true") != std::string::npos);
      printf("[stratum] authorize worker='%s': %s\n", worker_.c_str(), ok ? "OK" : "FAILED");
      fflush(stdout);
      return;
    }

    // 4) Share submit response (id >= 100)
    if (id >= 100) {
      if (line.find("\"result\":true") != std::string::npos) {
        uint64_t a = accepted_.fetch_add(1, std::memory_order_relaxed) + 1;
        printf("[stratum] SHARE #%llu ACCEPTED (req_id=%lld)\n",
               static_cast<unsigned long long>(a), static_cast<long long>(id));
      } else {
        uint64_t r = rejected_.fetch_add(1, std::memory_order_relaxed) + 1;
        printf("[stratum] SHARE REJECTED #%llu (req_id=%lld): %s\n",
               static_cast<unsigned long long>(r), static_cast<long long>(id), line.c_str());
      }
      fflush(stdout);
    }
  }

  void io_loop() {
    uint64_t next_submit_id = 100;
    while (running_.load()) {
      int fd = connect_socket();
      if (fd < 0) {
        fprintf(stderr, "[stratum] connect %s:%d failed; retrying in 1s...\n",
                host_.c_str(), port_);
        for (int i = 0; i < 10 && running_.load(); ++i) {
          std::this_thread::sleep_for(std::chrono::milliseconds(100));
        }
        continue;
      }

      connected_.store(true, std::memory_order_relaxed);
      printf("[stratum] connected to %s:%d\n", host_.c_str(), port_);
      fflush(stdout);

      uint16_t cur_prefix = 1;
      std::string sub_msg =
          "{\"id\":1,\"method\":\"mining.subscribe\",\"params\":[\"tensorhash-miner/1.2.0\"]}\n";
      std::string auth_msg =
          "{\"id\":2,\"method\":\"mining.authorize\",\"params\":[\"" + worker_ + "\",\"" +
          pass_ + "\"]}\n";

      bool alive = send_all(fd, sub_msg) && send_all(fd, auth_msg);
      std::string rx_buf;
      rx_buf.reserve(4096);

      while (alive && running_.load()) {
        // Flush any queued GPU share submissions immediately
        while (alive) {
          SubmitItem item;
          {
            std::lock_guard<std::mutex> lk(submit_mu_);
            if (submit_queue_.empty()) break;
            item = submit_queue_.front();
            submit_queue_.pop();
          }
          char nonce_hex[17];
          snprintf(nonce_hex, sizeof(nonce_hex), "%016llx",
                   static_cast<unsigned long long>(item.nonce));
          uint64_t rid = next_submit_id++;
          std::string msg = "{\"id\":" + std::to_string(rid) +
                            ",\"method\":\"mining.submit\",\"params\":[\"" + worker_ + "\",\"" +
                            item.job_id + "\",\"" + nonce_hex + "\"]}\n";
          if (!send_all(fd, msg)) {
            alive = false;
            break;
          }
          submitted_.fetch_add(1, std::memory_order_relaxed);
        }
        if (!alive) break;

        struct pollfd pfd {};
        pfd.fd = fd;
        pfd.events = POLLIN;
        int pr = ::poll(&pfd, 1, 20);
        if (pr < 0) {
          if (errno == EINTR) continue;
          alive = false;
          break;
        }
        if (pr == 0) continue;

        if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) {
          alive = false;
          break;
        }
        if (pfd.revents & POLLIN) {
          char chunk[1024];
          ssize_t n = ::recv(fd, chunk, sizeof(chunk), 0);
          if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            alive = false;
            break;
          }
          rx_buf.append(chunk, static_cast<size_t>(n));
          if (rx_buf.size() > kMaxLineBytes * 4) {
            fprintf(stderr, "[stratum] RX buffer exceeded bound; reconnecting.\n");
            alive = false;
            break;
          }
          size_t nl = 0;
          while ((nl = rx_buf.find('\n')) != std::string::npos) {
            std::string line = rx_buf.substr(0, nl);
            rx_buf.erase(0, nl + 1);
            if (!line.empty() && line.back() == '\r') line.pop_back();
            if (line.size() > kMaxLineBytes) {
              alive = false;
              break;
            }
            if (!line.empty()) {
              handle_line(line, cur_prefix);
            }
          }
        }
      }

      ::close(fd);
      connected_.store(false, std::memory_order_relaxed);
      if (running_.load()) {
        fprintf(stderr, "[stratum] disconnected; reconnecting in 1s...\n");
        for (int i = 0; i < 10 && running_.load(); ++i) {
          std::this_thread::sleep_for(std::chrono::milliseconds(100));
        }
      }
    }
  }

  std::string host_;
  int port_;
  std::string worker_;
  std::string pass_;
  std::atomic<bool> running_{false};
  std::atomic<bool> connected_{false};
  std::atomic<uint64_t> job_gen_{0};
  std::atomic<uint64_t> accepted_{0};
  std::atomic<uint64_t> rejected_{0};
  std::atomic<uint64_t> submitted_{0};
  std::mutex job_mu_;
  ActiveJob job_{};
  std::mutex submit_mu_;
  std::queue<SubmitItem> submit_queue_;
  std::thread net_thread_;
};

}  // namespace tensorhash_stratum
