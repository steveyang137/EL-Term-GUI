# EL-Term Pico 图像传输性能升级概要

本文记录 CDC（ELI1/ELA1）的性能观测与改进提案。HS_R3 高速接口的现行协议见 [ELH3 协议说明](protocol.md#hs_r3-bulk-out-elh3)。

## 一、当前瓶颈

PC 当前采用 stop-and-wait：

```text
发送 Frame N
    ↓
等待 Pico ACK N
    ↓
发送 Frame N+1
```

固件目前只有在以下工作全部结束后才返回 ACK：

```text
接收数据
→ 解压/XOR
→ CRC
→ 等待 display back buffer
→ 提交 display_present()
→ ACK
```

`display_get_back_buffer()` 在 `swap_pending` 时会失败，因此 ACK 经常要等待下一次屏幕换页。

测试画面中：

- Pico FPS：约 35
- TX：约 190–200 KB/s
- 单帧压缩后约 5.4 KB
- 每帧 ACK 周期约 28.6 ms

这说明主要瓶颈不是 PC 端渲染或压缩，而是 ACK 被显示扫描周期阻塞。

---

## 二、推荐方案：接收与显示解耦

ACK 的新语义：

> ACK OK 表示该帧已经成功解码、CRC 校验通过，并成为后续 XOR 帧的有效参考帧。

ACK 不再表示：

> 该帧已经真正切换到 EL 屏幕前台显示。

处理流程改为：

```text
接收到完整 packet
    ↓
验证 sequence/reference
    ↓
解码到工作缓冲区
    ↓
验证重建后 Frame CRC
    ↓
切换协议参考帧
    ↓
标记“有新画面等待显示”
    ↓
立即 ACK
    ↓
后台等待 display back buffer
    ↓
提交最新画面
```

这样 PC 收到 ACK 后可以立刻发送下一帧，不必等待 Pico 的屏幕换页。

现有 `ELI1/ELA1` 数据包格式不需要改变，PC 端暂时也不需要修改。

---

## 三、参考帧双缓冲

不能直接在当前 `image_reference` 上解码，因为 CRC 失败会破坏后续 XOR 链。

建议使用两个 32 KB 的行优先 Frame 缓冲区：

```c
static uint8_t reference_buffers[2][PANEL_FRAME_BYTES];

static uint8_t reference_index;
static uint8_t work_index;
```

解码规则：

```text
reference_buffers[reference_index]
    │
    ├── 作为 XOR 基准
    │
    ↓
解码到 reference_buffers[work_index]
    ↓
验证 CRC
    ↓
成功：交换 reference_index 和 work_index
失败：不交换，原参考帧保持不变
```

示意伪代码：

```c
uint8_t *reference = reference_buffers[reference_index];
uint8_t *work = reference_buffers[reference_index ^ 1];

decode_packet(packet, reference, work);

if (crc32(work) != header.frame_crc) {
    send_ack(sequence, IMAGE_STATUS_BAD_CRC);
    return;
}

reference_index ^= 1;
reference_sequence = header.sequence;
reference_crc = header.frame_crc;

presentation_pending = true;
presentation_sequence = header.sequence;

packet_pending = false;
send_ack(sequence, IMAGE_STATUS_OK);
```

相比当前实现只增加约 32 KB 内存。需要通过 linker map 确认最终 SRAM 使用量。

---

## 四、独立的显示提交任务

新增类似：

```c
void image_transport_present_task(void);
```

主循环中分别执行：

```c
image_transport_task();          // 接收、解码、CRC、ACK
image_transport_present_task();  // 将最新参考帧提交给显示驱动
```

显示任务逻辑：

```c
void image_transport_present_task(void) {
    if (!presentation_pending) {
        return;
    }

    uint8_t *back = display_get_back_buffer();
    if (back == NULL) {
        return;
    }

    convert_row_major_to_panel_layout(
        reference_buffers[reference_index],
        back
    );

    if (display_present()) {
        presented_sequence = presentation_sequence;
        presentation_pending = false;
    }
}
```

如果协议本身支持 panel layout，则对应数据可以直接复制，不必转换。

---

## 五、采用 latest-wins 显示策略

通信参考帧和实际显示帧必须分开理解：

- 每一个正确收到的帧都要推进协议参考帧。
- 屏幕来不及显示时，可以跳过中间画面。
- 下一次 back buffer 可用时，只显示最新画面。

例如：

```text
收到并 ACK：100 → 101 → 102 → 103
显示来不及切换：100 → 103
```

虽然 101、102 没有实际显示，但仍然必须依次参与 XOR 解码，否则 103 无法正确重建。

因此：

- 可以丢弃“显示机会”。
- 不能丢弃“协议参考帧更新”。
- 不允许直接用 display front/back buffer 作为 XOR reference。

---

## 六、ACK 处理要求

必须满足以下顺序：

1. 完整接收 payload。
2. 校验包头和长度。
3. 检查 sequence 和 reference。
4. 解压/XOR 到工作缓冲区。
5. 校验重建后 32 KB Frame CRC。
6. 切换 reference buffer。
7. 更新 reference sequence/CRC。
8. 标记画面等待显示。
9. 返回 ACK OK。

禁止在 CRC 验证或参考帧切换前发送 ACK，否则 PC 可能立即发送依赖该帧的下一张 XOR Frame。

现有 ACK 中的 `reference_crc` 应返回最新接受的协议参考帧 CRC，而不是当前正在显示的画面 CRC。

---

## 七、重复帧处理

如果收到与当前 reference 相同的：

- sequence
- frame CRC
- layout/flags

可以直接返回 ACK，不重新解码。

如果当前处于 Terminal 模式，同时 PC 重发已有图像，则应：

```text
退出 Terminal 显示模式
→ presentation_pending = true
→ ACK
```

这样重复帧也可以恢复图像显示。

---

## 八、BUSY 状态调整

不应因为以下情况返回 BUSY：

```text
display swap_pending
display back buffer 暂不可用
上一张画面还没有真正显示
```

这些情况只应该让 `image_transport_present_task()` 稍后重试。

BUSY 只用于真正无法接收或处理协议包的情况，例如：

- payload 缓冲区仍被占用
- 内部状态异常
- 接收队列已满

第一阶段继续使用一个 payload 缓冲区即可，因为 PC 仍然是 stop-and-wait。

---

## 九、自适应刷新率调整

当前耗时统计可能包含等待 display back buffer 的时间。解耦后建议分别统计：

```text
RX time       数据接收耗时
Decode time   解压/XOR耗时
CRC time      CRC耗时
ACK latency   从包接收开始到ACK发送
Queue age     从接受帧到提交显示的等待时间
```

不要再根据 `swap_pending` 等待时间判断传输性能或降低刷新率。

刷新率调整更适合参考：

- 显示画面合并/跳过次数
- presentation queue age
- 解码是否超过帧预算
- 最近一段时间的 ACK latency

---

## 十、建议增加的调试状态

固件 Debug/Status 中建议增加：

```text
received_packets
accepted_frames
submitted_frames
coalesced_frames
duplicate_packets
busy_packets
crc_errors
reference_errors

last_received_sequence
last_accepted_sequence
last_submitted_sequence

last_decode_us
average_decode_us
last_ack_latency_us
average_ack_latency_us
presentation_queue_age_us
display_swap_pending
```

其中 `coalesced_frames` 表示帧已经参与协议参考更新，但由于 latest-wins 没有真正显示。

---

## 十一、验收测试

固件端至少测试以下场景：

1. Keyframe 在 `swap_pending` 时仍能快速 ACK。
2. 上一帧尚未显示时，可以继续接收下一张 XOR Frame。
3. 连续 XOR 帧始终基于“最新接受帧”，而不是“最新显示帧”。
4. CRC 错误不会修改当前 reference。
5. 多帧积压时最终显示最新帧。
6. 重复包可以幂等 ACK。
7. Terminal 切换到图像模式正常。
8. RAW、8 KB XOR、小型 XOR 分别测试吞吐量。
9. 统计 ACK latency 的平均值和 P95。
10. 长时间运行后 reference CRC 不产生漂移。

目标：

```text
640×400 二值画面
压缩后约 5–8 KB/frame
稳定达到接近 60 FPS
TX 明显突破当前约 200 KB/s
```

---

## 十二、后续第二阶段：滑动窗口

第一阶段完成后，如果 ACK 已经提前但小包吞吐仍然不足，再实现 2～4 帧滑动窗口：

```text
PC: Frame 100 → 101 → 102 → 103
Pico:       ACK100 → ACK101 → ACK102
```

这一步需要 PC 和固件同时升级，涉及：

- RX packet ring
- ACK credits/window size
- 累计或逐包 ACK
- 多个压缩 payload 缓冲区
- 超时重传
- sequence 回绕

建议先完成兼容现有协议的“提前 ACK + 参考帧双缓冲”，测量结果后再决定是否需要滑动窗口。当前 60 FPS 目标大概率仅靠第一阶段就能明显改善。
