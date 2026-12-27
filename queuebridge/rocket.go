package main

import (
	"bytes"
	"compress/gzip"
	"compress/zlib"
	"context"
	"crypto/hmac"
	"crypto/sha1"
	"crypto/tls"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/klauspost/compress/zstd"
	"github.com/pierrec/lz4/v4"
	"io"
	"net"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
)

type fields map[string]string
type command struct {
	Code     int    `json:"code"`
	Language string `json:"language"`
	Version  int    `json:"version"`
	Opaque   int    `json:"opaque"`
	Flag     int    `json:"flag"`
	Ext      fields `json:"extFields"`
}

var errBroker = errors.New("broker rejected request")

const (
	queryConsumerOffset = 14
	queryNotFound       = 22
)

func (q request) remote(ctx context.Context, addr string, code int, f fields, body []byte) (command, []byte, error) {
	var resp command
	if q.User != "" {
		f["AccessKey"] = q.User
		keys := make([]string, 0, len(f))
		for k := range f {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		// RocketMQ ACL 1.0 wire signature.
		mac := hmac.New(sha1.New, []byte(q.Password))
		for _, k := range keys {
			io.WriteString(mac, f[k])
		}
		mac.Write(body)
		f["Signature"] = base64.StdEncoding.EncodeToString(mac.Sum(nil))
	}
	header, err := json.Marshal(command{Code: code, Language: "GO", Version: 317, Opaque: 1, Ext: f})
	if err != nil {
		return resp, nil, err
	}
	dial := (&net.Dialer{}).DialContext
	if q.TLS {
		dial = (&tls.Dialer{Config: &tls.Config{MinVersion: tls.VersionTLS12}}).DialContext
	}
	c, err := dial(ctx, "tcp", addr)
	if err != nil {
		return resp, nil, err
	}
	defer c.Close()
	if end, ok := ctx.Deadline(); ok {
		if err = c.SetDeadline(end); err != nil {
			return resp, nil, err
		}
	}
	frame := binary.BigEndian.AppendUint32(nil, uint32(4+len(header)+len(body)))
	frame = binary.BigEndian.AppendUint32(frame, uint32(len(header)))
	if _, err = c.Write(append(append(frame, header...), body...)); err != nil {
		return resp, nil, err
	}
	var prefix [8]byte
	if _, err = io.ReadFull(c, prefix[:]); err != nil {
		return resp, nil, err
	}
	size, h := int(binary.BigEndian.Uint32(prefix[:4]))-4, int(binary.BigEndian.Uint32(prefix[4:]))
	if size > 8<<20 || h > size || h < 2 {
		return resp, nil, errSize
	}
	data := make([]byte, size)
	if _, err = io.ReadFull(c, data); err != nil {
		return resp, nil, err
	}
	if json.Unmarshal(data[:h], &resp) != nil || resp.Opaque != 1 || resp.Flag&1 == 0 {
		return resp, nil, errBroker
	}
	if resp.Code == 16 {
		return resp, nil, errDenied
	}
	if code == queryConsumerOffset && resp.Code == queryNotFound {
		// The broker returns no offset when setZeroIfNotFound is false.
		if _, present := resp.Ext["offset"]; present || h != size {
			return resp, nil, errBroker
		}
		return resp, nil, nil
	}
	if resp.Code != 0 && !(code == 11 && (resp.Code == 19 || resp.Code == 20)) {
		return resp, nil, errBroker
	}
	return resp, data[h:], nil
}

var numericBrokerID = regexp.MustCompile(`([,{])\s*([0-9]+)\s*:`)

func rocket(ctx context.Context, q request) ([]item, error) {
	var out []item
	if q.Op == "probe" || q.Op == "list" {
		_, data, err := q.remote(ctx, q.Address, 206, fields{}, nil)
		if err != nil {
			return nil, err
		}
		var r struct{ TopicList []string }
		if json.Unmarshal(data, &r) != nil || r.TopicList == nil {
			return nil, errBroker
		}
		sort.Strings(r.TopicList)
		for _, t := range r.TopicList {
			out = append(out, item{Name: t})
		}
		return out, nil
	}
	_, data, err := q.remote(ctx, q.Address, 105, fields{"topic": q.Target}, nil)
	if err != nil {
		return nil, err
	}
	var route struct {
		BrokerDatas []struct {
			BrokerName  string
			BrokerAddrs map[string]string
		}
		QueueDatas []struct {
			BrokerName                    string
			ReadQueueNums, WriteQueueNums int
		}
	}
	// Fastjson on older NameServers emits numeric broker IDs without quotes.
	data = numericBrokerID.ReplaceAll(data, []byte(`$1"$2":`))
	if json.Unmarshal(data, &route) != nil || len(route.QueueDatas) == 0 {
		return nil, errBroker
	}
	addresses := map[string]string{}
	for _, b := range route.BrokerDatas {
		addresses[b.BrokerName] = b.BrokerAddrs["0"]
	}
	broker := q.Broker
	if broker == "" && len(route.QueueDatas) == 1 {
		broker = route.QueueDatas[0].BrokerName
	}
	available := false
	for _, b := range route.QueueDatas {
		n := b.ReadQueueNums
		if q.Op == "publish" {
			n = b.WriteQueueNums
		}
		if b.BrokerName == broker && q.Partition < n {
			available = true
		}
		if q.Op == "detail" {
			if n < 0 || n > 20000-len(out) {
				return nil, errSize
			}
			for i := range n {
				out = append(out, item{Name: fmt.Sprintf("Q%d", i), Partition: i, Key: b.BrokerName, Info: b.BrokerName})
			}
		}
	}
	if q.Op == "detail" {
		return out, nil
	}
	addr := addresses[broker]
	if !available || addr == "" {
		return nil, invalid
	}
	now := time.Now().UnixMilli()
	stamp := strconv.FormatInt(now, 10)
	f := fields{"topic": q.Target, "queueId": strconv.Itoa(q.Partition)}
	if q.Op == "publish" {
		props := ""
		if q.Key != "" {
			props += "KEYS\x01" + q.Key + "\x02"
		}
		if q.Tags != "" {
			props += "TAGS\x01" + q.Tags + "\x02"
		}
		f["producerGroup"] = q.qualify("fdshell")
		f["defaultTopic"] = "TBW102"
		f["defaultTopicQueueNums"] = "4"
		f["sysFlag"] = "0"
		f["bornTimestamp"] = stamp
		f["flag"] = "0"
		f["properties"] = props
		r, _, err := q.remote(ctx, addr, 10, f, []byte(q.Payload))
		if err != nil {
			return nil, err
		}
		off, err := strconv.ParseInt(r.Ext["queueOffset"], 10, 64)
		return []item{{Name: q.Target, Key: q.Key, Info: r.Ext["msgId"], Partition: q.Partition, Offset: off, Body: []byte(q.Payload), Time: now}}, err
	}
	if q.Op == "lag" {
		r, _, err := q.remote(ctx, addr, 30, f, nil)
		if err != nil {
			return nil, err
		}
		end, err := strconv.ParseInt(r.Ext["offset"], 10, 64)
		if err != nil || end < 0 {
			return nil, errBroker
		}
		f["consumerGroup"] = q.qualify(q.Key)
		f["setZeroIfNotFound"] = "false"
		r, _, err = q.remote(ctx, addr, queryConsumerOffset, f, nil)
		if err != nil {
			return nil, err
		}
		committed := int64(-1)
		if r.Code != queryNotFound {
			committed, err = strconv.ParseInt(r.Ext["offset"], 10, 64)
			if err != nil || committed < 0 {
				return nil, errBroker
			}
		}
		return []item{lagItem(
			fmt.Sprintf("Q%d", q.Partition),
			broker,
			q.Partition,
			committed,
			end,
		)}, nil
	}
	if q.Timestamp > 0 {
		f["timestamp"] = strconv.FormatInt(q.Timestamp, 10)
		r, _, err := q.remote(ctx, addr, 29, f, nil)
		if err != nil {
			return nil, err
		}
		delete(f, "timestamp")
		q.Offset, err = strconv.ParseInt(r.Ext["offset"], 10, 64)
		if err != nil || q.Offset < 0 {
			return nil, errBroker
		}
	}
	if q.Offset < 0 {
		r, _, err := q.remote(ctx, addr, 30, f, nil)
		if err != nil {
			return nil, err
		}
		end, err := strconv.ParseInt(r.Ext["offset"], 10, 64)
		if err != nil {
			return nil, err
		}
		r, _, err = q.remote(ctx, addr, 31, f, nil)
		if err != nil {
			return nil, err
		}
		lo, err := strconv.ParseInt(r.Ext["offset"], 10, 64)
		if err != nil {
			return nil, err
		}
		q.Offset = max(lo, end-int64(q.Limit))
	}
	f["consumerGroup"] = q.qualify("TOOLS_CONSUMER")
	f["queueOffset"] = strconv.FormatInt(q.Offset, 10)
	f["maxMsgNums"] = strconv.Itoa(q.Limit)
	f["sysFlag"] = "4"
	f["commitOffset"] = "0"
	f["suspendTimeoutMillis"] = "0"
	f["subscription"] = q.Tags
	if q.Tags == "" {
		f["subscription"] = "*"
	}
	f["subVersion"] = stamp
	f["expressionType"] = "TAG"
	_, data, err = q.remote(ctx, addr, 11, f, nil)
	if err != nil {
		return nil, err
	}
	return decodeRecords(data, q)
}

// Check exact tags after broker-side filtering on Remoting and Proxy.
func matchesTag(expr, tag string) bool {
	if expr == "" || expr == "*" {
		return true
	}
	for _, part := range strings.Split(expr, "||") {
		if tag != "" && strings.TrimSpace(part) == tag {
			return true
		}
	}
	return false
}

// Decode bounded commit-log records, including IPv6 hosts and two-byte topic lengths.
func decodeRecords(b []byte, q request) ([]item, error) {
	var out []item
	remaining := 4 << 20
	for len(b) > 0 {
		if len(b) < 91 {
			return nil, errBroker
		}
		n := int(binary.BigEndian.Uint32(b))
		if n < 91 || n > len(b) {
			return nil, errBroker
		}
		rec := b[:n]
		b = b[n:]
		magic := binary.BigEndian.Uint32(rec[4:])
		if magic != 0xDAA320A7 && magic != 0xDAA320AB {
			return nil, errBroker
		}
		flags := binary.BigEndian.Uint32(rec[36:])
		pos := 56
		if flags&16 != 0 {
			pos += 12
		}
		if pos+8 > n {
			return nil, errBroker
		}
		v := item{Name: q.Target, Partition: int(binary.BigEndian.Uint32(rec[12:])), Offset: int64(binary.BigEndian.Uint64(rec[20:])), Time: int64(binary.BigEndian.Uint64(rec[pos:]))}
		pos += 28
		if flags&32 != 0 {
			pos += 12
		}
		if pos+4 > n {
			return nil, errBroker
		}
		size := int(binary.BigEndian.Uint32(rec[pos:]))
		pos += 4
		if pos+size+2 > n {
			return nil, errBroker
		}
		v.Body = rec[pos : pos+size]
		pos += size
		if flags&1 != 0 {
			decoded, err := decompress(v.Body, (flags>>8)&7, remaining)
			v.Body = decoded
			if err != nil {
				return nil, err
			}
		}
		remaining -= len(v.Body)
		if remaining < 0 {
			return nil, errSize
		}
		if magic == 0xDAA320AB {
			pos += 2 + int(binary.BigEndian.Uint16(rec[pos:]))
		} else {
			pos += 1 + int(rec[pos])
		}
		if pos+2 > n {
			return nil, errBroker
		}
		props := int(binary.BigEndian.Uint16(rec[pos:]))
		pos += 2
		if pos+props > n {
			return nil, errBroker
		}
		for _, pair := range strings.Split(string(rec[pos:pos+props]), "\x02") {
			k, value, _ := strings.Cut(pair, "\x01")
			switch k {
			case "KEYS":
				v.Key = value
			case "TAGS":
				v.Info = value
			}
		}
		matchesKey := q.Key == "" || v.Key == q.Key || hasKey(strings.Fields(v.Key), q.Key)
		if matchesKey && matchesTag(q.Tags, v.Info) {
			out = append(out, v)
		}
		if len(out) >= q.Limit {
			break
		}
	}
	return out, nil
}

func (q request) qualify(t string) string {
	if q.Namespace == "" {
		return t
	}
	return q.Namespace + "%" + t
}
func rocketRequest(ctx context.Context, q request) ([]item, error) {
	list := q.Op == "list" || q.Op == "probe"
	if list {
		q.Target = q.Topic
	}
	if q.Proxy {
		return proxy(ctx, q)
	}
	if list && q.Target != "" {
		q.Op = "detail"
	}
	if q.Target != "" {
		q.Target = q.qualify(q.Target)
	}
	rows, e := rocket(ctx, q)
	if e != nil {
		return nil, e
	}
	if list && q.Topic != "" {
		if len(rows) == 0 {
			return nil, errBroker
		}
		return []item{{Name: q.Topic, Info: "Remoting"}}, nil
	}
	if q.Namespace != "" && (list || q.Op == "read" || q.Op == "publish") {
		filtered := rows[:0]
		for _, v := range rows {
			name, ok := strings.CutPrefix(v.Name, q.Namespace+"%")
			if ok {
				v.Name = name
				filtered = append(filtered, v)
			}
		}
		return filtered, nil
	}
	return rows, nil
}
func decompress(body []byte, kind uint32, remaining int) ([]byte, error) {
	src := bytes.NewReader(body)
	var r io.Reader
	switch kind {
	case 0, 3:
		var z io.ReadCloser
		var e error
		if bytes.HasPrefix(body, []byte{0x1f, 0x8b}) {
			z, e = gzip.NewReader(src)
		} else {
			z, e = zlib.NewReader(src)
		}
		if e != nil {
			return nil, e
		}
		defer z.Close()
		r = z
	case 1:
		r = lz4.NewReader(src)
	case 2:
		z, e := zstd.NewReader(src, zstd.WithDecoderMaxMemory(16<<20), zstd.WithDecoderConcurrency(1))
		if e != nil {
			return nil, e
		}
		defer z.Close()
		r = z
	default:
		return nil, errUnsupported
	}
	data, e := io.ReadAll(io.LimitReader(r, int64(remaining+1)))
	if len(data) > remaining {
		return nil, errSize
	}
	return data, e
}
