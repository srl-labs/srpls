.PHONY: lint build install

lint:
	docker run --rm -v $(CURDIR):/app -w /app golangci/golangci-lint:latest golangci-lint run --fix ./...

build:
	go build -o bin/srpls .

install:
	go build -o $(HOME)/.srpls/srpls .
