package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"time"

	amqp "github.com/rabbitmq/amqp091-go"
)

var errManagement = errors.New("management")
var errRouting = errors.New("unroutable")

func management(ctx context.Context, q request) ([]item, error) {
	host, _, err := net.SplitHostPort(q.Address)
	if err != nil {
		return nil, err
	}
	scheme, port := "http", "15672"
	if q.TLS {
		scheme, port = "https", "15671"
	}
	if q.Management != 0 {
		port = strconv.Itoa(int(q.Management))
	}
	resource := q.Op
	var columns string
	switch resource {
	case "list":
		resource = "queues"
		columns = "name,type,messages,consumers,messages_ready,messages_unacknowledged"
	case "bindings":
		columns = "source,destination,routing_key"
	case "exchanges":
		columns = "name,type"
	default:
		return nil, invalid
	}
	endpoint := scheme + "://" + net.JoinHostPort(host, port) + "/api/" + resource + "/" + url.PathEscape(q.Database)
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodGet,
		endpoint+"?columns="+columns,
		nil,
	)
	if err != nil {
		return nil, err
	}
	req.SetBasicAuth(q.User, q.Password)
	client := &http.Client{Transport: &http.Transport{TLSClientConfig: q.config()}, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	defer client.CloseIdleConnections()
	resp, err := client.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode == http.StatusUnauthorized || resp.StatusCode == http.StatusForbidden {
		return nil, errDenied
	}
	if resp.StatusCode != 200 {
		return nil, errManagement
	}
	var rows []struct {
		Name, Type, Source, Destination string
		Messages, Consumers             *int64
		Ready                           *int64 `json:"messages_ready"`
		Unacked                         *int64 `json:"messages_unacknowledged"`
		RoutingKey                      string `json:"routing_key"`
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, (8<<20)+1))
	if err != nil {
		return nil, err
	}
	if len(data) > 8<<20 {
		return nil, errSize
	}
	if json.Unmarshal(data, &rows) != nil {
		return nil, errManagement
	}
	if len(rows) > 20000 {
		return nil, errSize
	}
	out := make([]item, 0, len(rows))
	for _, r := range rows {
		v := item{Name: r.Name, Info: r.Type}
		switch resource {
		case "queues":
			v.Metrics = &metrics{Ready: r.Ready, Unacked: r.Unacked, Consumers: r.Consumers}
			if r.Messages != nil && r.Consumers != nil {
				v.Info = fmt.Sprintf("%d  ·  %d consumers", *r.Messages, *r.Consumers)
			}
		case "bindings":
			v.Name = r.Source + " → " + r.Destination
			v.Info = r.RoutingKey
		}
		out = append(out, v)
	}
	return out, nil
}
func rabbit(ctx context.Context, q request) ([]item, error) {
	if q.Database == "" {
		q.Database = "/"
	}
	switch q.Op {
	case "list", "bindings", "exchanges":
		return management(ctx, q)
	}
	scheme := "amqp"
	cfg := amqp.Config{Vhost: q.Database, SASL: []amqp.Authentication{&amqp.PlainAuth{Username: q.User, Password: q.Password}}, Dial: amqp.DefaultDial(4 * time.Second)}
	if q.TLS {
		scheme = "amqps"
		cfg.TLSClientConfig = q.config()
	}
	conn, err := amqp.DialConfig(scheme+"://"+q.Address, cfg)
	if err != nil {
		return nil, err
	}
	defer conn.Close()
	ch, err := conn.Channel()
	if err != nil {
		return nil, err
	}
	defer ch.Close()
	switch q.Op {
	case "probe":
		return nil, nil
	case "exchange":
		return nil, ch.ExchangeDeclare(q.Target, q.Key, true, false, false, false, nil)
	case "declare":
		_, err := ch.QueueDeclare(q.Target, true, false, false, false, nil)
		return nil, err
	case "bind":
		return nil, ch.QueueBind(q.Target, q.Key, q.Exchange, false, nil)
	case "publish":
		if err := ch.Confirm(false); err != nil {
			return nil, err
		}
		returned := ch.NotifyReturn(make(chan amqp.Return, 1))
		confirmation, err := ch.PublishWithDeferredConfirmWithContext(ctx, q.Exchange, q.Target, true, false, amqp.Publishing{DeliveryMode: 2, Timestamp: time.Now(), Body: []byte(q.Payload)})
		if err != nil {
			return nil, err
		}
		ack, err := confirmation.WaitContext(ctx)
		if err != nil {
			return nil, err
		}
		// Only a basic.return proves the message was unroutable. A closed
		// channel or nack is not evidence of a bad routing key.
		if !ack {
			return nil, errBroker
		}
		select {
		case _, ok := <-returned:
			if ok {
				return nil, errRouting
			}
		default:
		}
		return []item{{Name: q.Target, Key: q.Target, Info: q.Exchange, Body: []byte(q.Payload), Time: time.Now().UnixMilli()}}, nil
	}
	var out []item
	size := 0
	for range q.Limit {
		d, ok, err := ch.Get(q.Target, false)
		if err != nil {
			return nil, err
		}
		if !ok {
			break
		}
		// Include every field counted by execute before acknowledging a delivery.
		size += len(d.Body) + len(q.Target) + len(d.RoutingKey) + len(d.Exchange)
		if size > 4<<20 {
			return nil, errSize
		}
		v := item{Name: q.Target, Key: d.RoutingKey, Info: d.Exchange, Body: d.Body}
		if !d.Timestamp.IsZero() {
			v.Time = d.Timestamp.UnixMilli()
		}
		out = append(out, v)
		// Destructive mode always removes at most one message.
		if q.Op == "ack" {
			// Account for Base64 and escaped routing fields before removing
			// the delivery. Closing without an ack makes it eligible again.
			if q.AckLimit > 0 {
				data, err := json.Marshal(out)
				if err != nil || len(data) > q.AckLimit {
					return nil, errSize
				}
			}
			return out, d.Ack(false)
		}
	}
	if len(out) > 0 {
		err = ch.Nack(0, true, true)
	}
	return out, err
}
