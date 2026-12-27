package main

import (
	"context"
	"crypto/sha512"
	"fmt"
	"sort"
	"time"

	"github.com/IBM/sarama"
	"github.com/xdg/scram"
)

type saslClient struct {
	*scram.ClientConversation
	hash scram.HashGeneratorFcn
}

func (s *saslClient) Begin(user, password, authz string) error {
	client, err := s.hash.NewClient(user, password, authz)
	if err != nil {
		return err
	}
	s.ClientConversation = client.NewConversation()
	return nil
}

func kafka(ctx context.Context, q request) ([]item, error) {
	c := sarama.NewConfig()
	c.ClientID = "fdshell"
	c.Version = sarama.V2_4_0_0
	c.Net.DialTimeout = 3 * time.Second
	c.Net.ReadTimeout = 4 * time.Second
	c.Net.WriteTimeout = 4 * time.Second
	c.Metadata.Retry.Max = 1
	c.Metadata.Full = false
	c.Metadata.AllowAutoTopicCreation = false
	c.Producer.RequiredAcks = sarama.WaitForAll
	c.Producer.Return.Successes = true
	c.Producer.Retry.Max = 0
	c.Producer.Partitioner = sarama.NewManualPartitioner
	c.Consumer.Return.Errors = true
	c.Consumer.Offsets.AutoCommit.Enable = false
	c.Consumer.Fetch.Max = 4 << 20
	if q.TLS {
		c.Net.TLS.Enable = true
		c.Net.TLS.Config = q.config()
		c.Net.TLS.Config.ServerName = ""
	}
	if q.User != "" {
		c.Net.SASL.Enable = true
		c.Net.SASL.User = q.User
		c.Net.SASL.Password = q.Password
		switch q.Database {
		case "SCRAM-SHA-256", "SCRAM-SHA-512":
			c.Net.SASL.Mechanism = sarama.SASLMechanism(q.Database)
			c.Net.SASL.SCRAMClientGeneratorFunc = func() sarama.SCRAMClient {
				h := scram.SHA256
				if q.Database == "SCRAM-SHA-512" {
					h = sha512.New
				}
				return &saslClient{hash: h}
			}
		case "", "PLAIN":
		default:
			return nil, invalid
		}
	}
	client, err := sarama.NewClient([]string{q.Address}, c)
	if err != nil {
		return nil, err
	}
	defer client.Close()
	var out []item
	switch q.Op {
	case "probe":
		return nil, client.RefreshMetadata()
	case "brokers":
		if err := client.RefreshMetadata(); err != nil {
			return nil, err
		}
		for _, b := range client.Brokers() {
			out = append(out, item{Name: b.Addr(), Info: fmt.Sprintf("ID %d", b.ID())})
		}
		return out, nil
	case "list":
		if err := client.RefreshMetadata(); err != nil {
			return nil, err
		}
		topics, err := client.Topics()
		if err != nil {
			return nil, err
		}
		sort.Strings(topics)
		for _, t := range topics {
			p, err := client.Partitions(t)
			if err != nil {
				return nil, err
			}
			out = append(out, item{Name: t, Info: fmt.Sprintf("%d P", len(p))})
		}
		return out, nil
	case "groups", "lag", "create":
		// A lazy client has no controller until the first metadata request.
		if err := client.RefreshMetadata(); err != nil {
			return nil, err
		}
		admin, err := sarama.NewClusterAdminFromClient(client)
		if err != nil {
			return nil, err
		}
		defer admin.Close()
		if q.Op == "create" {
			return nil, admin.CreateTopic(q.Target, &sarama.TopicDetail{NumPartitions: int32(q.Partition), ReplicationFactor: -1}, false)
		}
		if q.Op == "groups" {
			groups, err := admin.ListConsumerGroups()
			for name, kind := range groups {
				out = append(out, item{Name: name, Info: kind})
			}
			sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
			return out, err
		}
		parts, err := client.Partitions(q.Target)
		if err != nil {
			return nil, err
		}
		offsets, err := admin.ListConsumerGroupOffsets(q.Key, map[string][]int32{q.Target: parts})
		if err != nil {
			return nil, err
		}
		for _, p := range parts {
			b := offsets.GetBlock(q.Target, p)
			if b == nil {
				return nil, invalid
			}
			if b.Err != sarama.ErrNoError {
				return nil, b.Err
			}
			end, err := client.GetOffset(q.Target, p, sarama.OffsetNewest)
			if err != nil {
				return nil, err
			}
			out = append(out, lagItem(
				fmt.Sprintf("P%d", p),
				"",
				int(p),
				b.Offset,
				end,
			))
		}
		return out, nil
	case "publish":

		producer, err := sarama.NewSyncProducerFromClient(client)
		if err != nil {
			return nil, err
		}
		defer producer.Close()
		msg := &sarama.ProducerMessage{Topic: q.Target, Partition: int32(q.Partition), Value: sarama.StringEncoder(q.Payload)}
		if q.Key != "" {
			msg.Key = sarama.StringEncoder(q.Key)
		}
		p, offset, err := producer.SendMessage(msg)
		return []item{{Name: q.Target, Partition: int(p), Offset: offset, Key: q.Key, Time: time.Now().UnixMilli(), Body: []byte(q.Payload)}}, err
	case "detail":
		parts, err := client.Partitions(q.Target)
		if err != nil {
			return nil, err
		}
		for _, p := range parts {
			lo, err := client.GetOffset(q.Target, p, sarama.OffsetOldest)
			if err != nil {
				return nil, err
			}
			hi, err := client.GetOffset(q.Target, p, sarama.OffsetNewest)
			if err != nil {
				return nil, err
			}
			leader, err := client.Leader(q.Target, p)
			if err != nil {
				return nil, err
			}
			out = append(out, item{Name: fmt.Sprintf("P%d", p), Partition: int(p), Metrics: &metrics{Start: &lo, End: &hi}, Info: fmt.Sprintf("[%d, %d)  ·  %s", lo, hi, leader.Addr())})
		}
		return out, nil
	}
	p := int32(q.Partition)
	lo, err := client.GetOffset(q.Target, p, sarama.OffsetOldest)
	if err != nil {
		return nil, err
	}
	hi, err := client.GetOffset(q.Target, p, sarama.OffsetNewest)
	if err != nil {
		return nil, err
	}
	start := q.Offset
	if q.Timestamp > 0 {
		start, err = client.GetOffset(q.Target, p, q.Timestamp)
		if err != nil {
			return nil, err
		}
		if start < 0 {
			return nil, nil
		}
	}
	if start < 0 {
		start = max(lo, hi-int64(q.Limit))
	}
	if start >= hi {
		return nil, nil
	}
	consumer, err := sarama.NewConsumerFromClient(client)
	if err != nil {
		return nil, err
	}
	defer consumer.Close()
	part, err := consumer.ConsumePartition(q.Target, p, max(lo, start))
	if err != nil {
		return nil, err
	}
	defer part.Close()
	var size int
	for len(out) < q.Limit {
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-time.After(1800 * time.Millisecond):
			return out, nil
		case e, ok := <-part.Errors():
			if !ok {
				return out, nil
			}
			return nil, e.Err
		case m, ok := <-part.Messages():
			if !ok || m.Offset >= hi {
				return out, nil
			}
			size += len(m.Value) + len(m.Key)
			if size > 4<<20 {
				return nil, errSize
			}
			out = append(out, item{Name: m.Topic, Partition: int(p), Offset: m.Offset, Key: string(m.Key), Time: m.Timestamp.UnixMilli(), Body: m.Value})
			if m.Offset == hi-1 {
				return out, nil
			}
		}
	}
	return out, nil
}
